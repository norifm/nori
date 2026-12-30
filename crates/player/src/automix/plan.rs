//! Transition planning: a pure function from two analyses and the settings to a `TransitionPlan`.
//! The fallback ladder, most to least informed:
//!
//! 1. both grids confident, tempos within reach: beat-matched, the incoming drop (or intro end, or a phrase line)
//!    landing on an outgoing downbeat where the bass swaps. Camelot distance sets length and filter. An end whose
//!    constant grid fails but whose beats follow a steady curve ([`super::curve`]) is gridded by them, and its mix
//!    must then lock beat by beat;
//! 2. one grid: a fade on its downbeats; in the DJ style, an echo-out of the outgoing song after its last line
//!    instead, on its grid or its tempo;
//! 3. an analysis but no usable grid: MixRamp overlap with a filter sweep;
//! 4. nothing known: a fixed equal-power crossfade;
//! 5. songs of one album running on into each other ([`runs_on`]): gapless.
//!
//! Loudness or timbre gaps only shorten; gates never upgrade a transition. DJ runs up to 32 bars, loops an instrumental
//! intro to make the run-up, glides the tempo between the songs during the mix, and lands the incoming drop on the
//! outgoing song's last one (a double drop).
//!
//! At most `MAX_SKIP_MS` of either track's music goes unplayed (silence is free), or for a double drop
//! `DOUBLE_DROP_MAX_SKIP_MS` of the outgoing one. A DJ can cue past a quiet build or a sub-bass intro within
//! `CUED_PAST_MS` and a quarter of the track. The outgoing song may be left early at a closing breakdown or
//! before a hidden track (`Ending`) within that cap, and by a DJ whose next song finds nothing to go on in its last bars
//! a phrase before them ([`left_sooner`]). What such an exit or cue may never cost is in [`protection`].

mod arrival;
mod audition;
mod bridge;
mod ear;
mod forecast;
mod handoff;
mod last_line;
mod moves;
mod opening;
pub use opening::sung_opening;
mod performance;
pub use performance::Performance;
pub(super) mod phrases;
mod protection;
mod quiet;
mod search;
mod second;
use search::{Alternatives, Search};
mod story;
mod voicing;
mod warp;
mod wash;
mod word;

use moves::{Move, Pair};
use super::structure::{harmony_fit, key_distance, transposed_key};
use super::curve::Curve;
use super::loudness::edge_power;
use super::phrase;
use std::borrow::Cow;
use super::tempo::fold;
use crate::played::Offers;
use crate::types::{AutoMixSettings, BassSwap, Bend, DeckEq, Echo, FadeCurve, Glide, InLoop, KeyShift, MixStyle, OutLoop, Sweep, Tail, TrackAnalysis, TransitionKind, TransitionPlan, VocalDuck};

pub(crate) const MAX_SKIP_MS: i64 = 15_000;
/// The outgoing music a double drop may leave unplayed: the outro after its last drop.
pub(crate) const DOUBLE_DROP_MAX_SKIP_MS: i64 = 32_000;
pub(crate) const MIN_BPM_CONFIDENCE: f32 = 0.5;
pub(crate) const MIN_STABILITY: f32 = 0.6;
/// Varispeed moves pitch 0.34 semitone per 2 %; beyond that detuning is audible.
pub(crate) const VARISPEED_MAX_PCT: f64 = 2.0;
/// Longest fixed crossfade.
const MAX_BLIND_FADE_MS: i64 = 12_000;
/// Shortest overlap that is still a fade rather than a click guard.
const MIN_FADE_MS: i64 = 300;
/// Give a bare attack just enough fade to avoid a splice, in ms.
const DECLICK_MS: f64 = 20.0;
/// Shortest MixRamp overlap: shorter overlaps on a fading ending are heard as no mix at all.
const MIN_MIXRAMP_MS: i64 = 5_000;
/// A track shorter than this is an interlude or a skit, a bridge between its neighbours: the third of
/// it a transition may take can't hold an overlap heard as a mix, so it plays whole.
pub(crate) const INTERLUDE_MS: i64 = 3 * MIN_MIXRAMP_MS;
const BASS_CUT_HZ: f32 = 180.0;
const SWEEP_FROM_HZ: f32 = 18_000.0;
/// Where the outgoing low-pass of a beat-matched mix ends.
const SWEEP_TO_HZ_MATCHED: f32 = 800.0;
/// A fade's soft low-pass over clashing keys.
const SWEEP_TO_HZ_SOFT: f32 = 2_500.0;

fn low_pass(start_ms: i64, end_ms: i64, to_hz: f32) -> Sweep {
    Sweep { start_ms, end_ms, from_hz: SWEEP_FROM_HZ, to_hz }
}

fn blank(kind: TransitionKind, out_start: i64, in_start: i64, duration: i64, reason: String) -> TransitionPlan {
    TransitionPlan {
        kind,
        out_start_ms: out_start,
        in_start_ms: in_start,
        duration_ms: duration,
        tempo_ratio: 1.0,
        tempo_ramp_beats: 0,
        tempo_ramp_ms: 0,
        keep_pitch: true,
        fade_curve: FadeCurve::EqualPower,
        out_fade_start_ms: 0,
        out_fade_end_ms: duration,
        in_fade_start_ms: 0,
        in_fade_end_ms: duration,
        out_tail: None,
        out_gain_db: 0.0,
        in_gain_db: 0.0,
        opening: None,
        room_tail_ms: 0,
        fader_ride: None,
        bass_swap: None,
        highs_in: None,
        held_back: None,
        out_unsung_from_ms: None,
        low_pass: None,
        high_pass: None,
        echo: None,
        out_loop: None,
        vocal_duck: None,
        in_loop: None,
        loop_pickup: None,
        bend: None,
        in_low_pass: None,
        in_high_pass: None,
        mid_dip: None,
        out_eq: None,
        in_eq: None,
        noise: None,
        reverb: None,
        in_delay_ms: 0,
        out_glide: None,
        brake: None,
        roll: None,
        in_key: None,
        in_rates: Vec::new(),
        out_rates: Vec::new(),
        takeover_ms: None,
        reason,
    }
}

/// A recording can change under the same id. An unknown length cannot tell two files apart.
pub fn matches_duration(measured_ms: i64, expected_ms: i64) -> bool {
    measured_ms <= 0 || crate::transitions::whole_song(measured_ms, expected_ms)
}

/// An analysis only counts when it is sane and describes this file.
fn usable(a: Option<&TrackAnalysis>, duration_ms: i64) -> Option<&TrackAnalysis> {
    a.filter(|a| sound(a) && matches_duration(a.duration_ms, duration_ms))
}

/// Whether the last 200 ms of one file and the first 200 ms of the next carry
/// the same sound across an album seam.
pub fn runs_on(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64) -> bool {
    let (Some(t), Some(h)) = (usable(out, out_duration_ms).and_then(|a| a.tail.as_ref()), usable(inc, in_duration_ms).and_then(|b| b.head.as_ref())) else {
        return false;
    };
    if t.bands.is_empty() || t.bands.len() != h.bands.len() || t.chroma.len() != 12 || h.chroma.len() != 12 {
        return false;
    }
    let apart = t.bands.iter().zip(&h.bands).map(|(x, y)| (x - y).abs()).sum::<f32>() / t.bands.len() as f32;
    // Two different notes can carry the same power in every octave.
    let notes = t.chroma.iter().zip(&h.chroma).map(|(x, y)| x * y).sum::<f32>();
    t.db >= SEAM_HEARD_DB && h.db >= SEAM_HEARD_DB && (t.db - h.db).abs() <= SEAM_STEP_DB && apart <= SEAM_APART_DB && notes >= SEAM_CHROMA
}

/// Minimum level in dBFS, maximum level step and maximum mean band difference in dB.
const SEAM_HEARD_DB: f32 = -60.0;
const SEAM_STEP_DB: f32 = 6.0;
const SEAM_APART_DB: f32 = 7.0;
/// Minimum cosine similarity of the notes on either side of the join.
const SEAM_CHROMA: f32 = 0.8;

/// The fastest tempo a stored grid may have and still be taken for one.
const MAX_BPM: f64 = 1_000.0;
/// Positions beyond this (ms, a hundred hours) are corrupt.
pub(crate) const MAX_MS: f64 = 3.6e8;

/// Whether every number a plan uses is finite and in range. A corrupt row is ignored rather than planned into
/// nonsense or a panic on the engine thread.
fn sound(a: &TrackAnalysis) -> bool {
    let tempo = |b: f64| b == 0.0 || (1.0..=MAX_BPM).contains(&b);
    let place = |ms: f64| ms.is_finite() && ms.abs() <= MAX_MS;
    let whole = |ms: i64| (ms as f64).abs() <= MAX_MS;
    let share = |v: f32| v.is_finite();
    [a.bpm, a.intro_bpm, a.outro_bpm].into_iter().all(tempo)
        && a.intro_bars.iter().chain(&a.outro_bars).all(|b| whole(b.start_ms) && [b.level_db, b.low_db, b.pulse, b.voice, b.change].into_iter().all(share))
        && a.intro_beats.iter().chain(&a.outro_beats).all(|b| whole(b.at_ms))
        && [a.beat_offset_ms, a.intro_beat_offset_ms, a.outro_beat_offset_ms].into_iter().all(place)
        && [a.duration_ms, a.silence_start_ms, a.silence_end_ms, a.mixramp_start_ms, a.mixramp_end_ms, a.intro_end_ms, a.outro_start_ms, a.drop_ms, a.exit_ms, a.gap_ms, a.gap_end_ms,
            a.vocal_start_ms, a.vocal_end_ms, a.stop_ms, a.last_drop_ms, a.intro_grid_from_ms, a.intro_grid_to_ms, a.outro_grid_from_ms, a.outro_grid_to_ms]
            .into_iter()
            .all(whole)
        && [
            a.bpm_confidence,
            a.stability,
            a.downbeat_confidence,
            a.lufs,
            a.key_confidence,
            a.outro_centroid,
            a.intro_centroid,
            a.outro_bpm_confidence,
            a.outro_stability,
            a.intro_bpm_confidence,
            a.intro_stability,
            a.drop_runup_tonal_db,
        ]
        .into_iter()
        .all(share)
}

/// Use four beats when the meter is unknown.
pub(super) fn bar_beats(a: &TrackAnalysis) -> i64 {
    i64::from(super::end_meter(a, 0))
}

/// Bar starts of one end, counted on its constant grid. One count over a minute can be a beat or two out by the time it
/// reaches the mix: a drifting band slips a beat against the grid and a song can drop one. The bar starts stored around
/// a place then say where the bar really is.
struct Bars<'a> {
    offset: f64,
    beat: f64,
    meter: i64,
    phase: i64,
    heard: &'a [crate::types::Beat],
}

/// Bars either side of a place whose stored starts are asked, and the fewest that can move the count.
const LOCAL_BARS: f64 = 3.0;
const LOCAL_STARTS: usize = 3;

impl<'a> Bars<'a> {
    fn new(song: &TrackAnalysis, heard: &'a [crate::types::Beat], beat: f64) -> Self {
        Bars { offset: song.beat_offset_ms, beat, meter: bar_beats(song), phase: i64::from(song.downbeat_phase), heard }
    }

    /// The end of an outgoing song, on beats of `beat` ms.
    fn leaving(a: &'a TrackAnalysis, beat: f64) -> Self {
        Self::new(a, &a.outro_beats, beat)
    }

    /// The opening of an incoming one.
    fn entering(b: &'a TrackAnalysis, beat: f64) -> Self {
        Self::new(b, &b.intro_beats, beat)
    }

    fn at(&self, n: i64) -> f64 {
        self.offset + n as f64 * self.beat
    }

    /// The beat of the bar that starts one around `t`, when enough of the starts stored there say so: two in three on
    /// the same beat. Starts between two beats of the grid are at another tempo or off it, and say nothing.
    fn heard_phase(&self, t: f64) -> Option<i64> {
        const MOST: usize = 16;
        if self.meter as usize > MOST {
            return None;
        }
        let reach = LOCAL_BARS * self.meter as f64 * self.beat;
        let from = self.heard.partition_point(|x| (x.at_ms as f64) < t - reach);
        let mut votes = [0usize; MOST];
        for x in self.heard[from..].iter().take_while(|x| x.at_ms as f64 <= t + reach).filter(|x| x.downbeat) {
            let n = (x.at_ms as f64 - self.offset) / self.beat;
            if (n - n.round()).abs() <= 0.25 {
                votes[(n.round() as i64).rem_euclid(self.meter) as usize] += 1;
            }
        }
        let total: usize = votes.iter().sum();
        let (phase, &most) = votes.iter().enumerate().max_by_key(|v| v.1)?;
        (most >= LOCAL_STARTS && 3 * most >= 2 * total).then_some(phase as i64)
    }

    /// That beat, or the whole end's own count.
    fn local_phase(&self, t: f64) -> i64 {
        self.heard_phase(t).unwrap_or(self.phase.rem_euclid(self.meter))
    }

    /// The last bar start at or before `t`.
    fn before(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat).floor() as i64;
        self.at(n - (n - self.local_phase(t)).rem_euclid(self.meter))
    }

    /// The first bar start from `t` (a quarter beat early still counts).
    fn from(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat - 0.25).ceil() as i64;
        self.at(n + (self.local_phase(t) - n).rem_euclid(self.meter))
    }

    /// The bar start `bars` bars back from the one at `last`.
    fn back(&self, last: f64, bars: i64) -> f64 {
        if bars == 0 { last } else { self.near(last - (bars * self.meter) as f64 * self.beat) }
    }

    /// Round to a beat before choosing the nearest bar. A cue up to
    /// half a beat before the midpoint can still take the later bar.
    fn near(&self, t: f64) -> f64 {
        let n = ((t - self.offset) / self.beat).round() as i64;
        let ahead = (self.local_phase(t) - n).rem_euclid(self.meter);
        self.at(n + if 2 * ahead > self.meter { ahead - self.meter } else { ahead })
    }
}

pub(super) fn grid_ok(a: &TrackAnalysis) -> bool {
    a.bpm > 0.0 && a.bpm.is_finite() && a.bpm_confidence >= MIN_BPM_CONFIDENCE && a.stability >= MIN_STABILITY
}

/// `a` with its grid replaced by the one measured over one end: live bands drift and songs change tempo, so
/// the whole-song grid is wrong at the ends. The end's grid wins unless only the whole-song grid is usable; `None`
/// keeps the whole-song grid. `meter` is the end's own metre (Beat This!), 0 for none.
fn with_grid(a: &TrackAnalysis, bpm: f64, confidence: f32, offset_ms: f64, stability: f32, phase: i32, meter: i32) -> Option<TrackAnalysis> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let beats_per_bar = super::end_meter(a, meter);
    let w = TrackAnalysis { bpm, bpm_confidence: confidence, beat_offset_ms: offset_ms, stability, downbeat_phase: phase, beats_per_bar, ..a.clone() };
    (grid_ok(&w) || !grid_ok(a)).then_some(w)
}

/// Where the grid a song is mixed on at one end comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Gridded {
    /// A constant grid measured over the end (or over the whole song).
    Measured,
    /// The end's beats ([`Curve`]): a beat-matched mix on it must lock to them beat by beat.
    Beats,
}

/// Beats of the curve a grid drawn from it spans, bars: the bars next to the mix.
const CURVE_GRID_BARS: usize = 4;
/// Two tempos this close (a share) are the same, at some level.
const LEVEL_SLACK: f64 = 0.04;

/// How `bpm` counts the beats of `other`, when at another level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    /// Twice or half as fast: the beats still fall together.
    Octave,
    /// Three beats against two: they do not.
    ThreeTwo,
}

fn other_level(bpm: f64, other: f64) -> Option<Level> {
    let near = |k: f64| (bpm / (other * k) - 1.0).abs() <= LEVEL_SLACK;
    if near(2.0) || near(0.5) {
        Some(Level::Octave)
    } else if near(1.5) || near(2.0 / 3.0) {
        Some(Level::ThreeTwo)
    } else {
        None
    }
}

/// A slow count can mark two pulses per bar, a fast one eight.
/// If both readings agree on four consecutive bars, keep the grid
/// that already puts the four beats of each bar in the right place.
fn confirms_bars(m: &TrackAnalysis, c: &Curve, outro: bool) -> bool {
    if bar_beats(m) != 4 { return false; }
    let period = 60_000.0 / m.bpm;
    let first = m.beat_offset_ms + f64::from(m.downbeat_phase) * period;
    let mut previous = None;
    let mut count = 0;
    for i in 0..c.points.len() {
        let p = c.points[if outro { c.points.len() - 1 - i } else { i }];
        if !p.downbeat || !p.sure || p.filled || p.outlier { continue; }
        let beats = (p.heard_ms - first) / period;
        let bar = (beats / 4.0).round() as i64;
        if (beats - 4.0 * bar as f64).abs() > 0.15
            || previous.is_some_and(|last: i64| last.abs_diff(bar) != 1) { return false; }
        previous = Some(bar);
        count += 1;
        if count > CURVE_GRID_BARS { return true; }
    }
    false
}

/// `a` gridded at one end (`outro`, else its opening). The end's measured grid, unless the beat model's beats, keeping
/// to one tempo, count it at another level (the model knows which beat better than the classical tracker): then their
/// curve's grid where it holds, keeping the measured four-count when both agree on the bars. Otherwise keep the
/// measured grid when the two only differ by an octave, none at three against
/// two. Beats that wander off one tempo say nothing of the level. An end without a confident grid takes its curve's
/// where it holds, or over its steady bars nearest the mix; its beats following none, it has no grid; without beats it
/// takes the whole song's.
fn end_grid(a: &TrackAnalysis, outro: bool) -> (TrackAnalysis, Gridded, Option<Curve>) {
    let (bpm, confidence, offset, stability, phase, meter, beats, source) = if outro {
        (a.outro_bpm, a.outro_bpm_confidence, a.outro_beat_offset_ms, a.outro_stability, a.outro_downbeat_phase, a.outro_beats_per_bar, &a.outro_beats, a.outro_grid_source)
    } else {
        (a.intro_bpm, a.intro_bpm_confidence, a.intro_beat_offset_ms, a.intro_stability, a.intro_downbeat_phase, a.intro_beats_per_bar, &a.intro_beats, a.intro_grid_source)
    };
    let unspanned = |x: TrackAnalysis| if outro { TrackAnalysis { outro_grid_from_ms: 0, outro_grid_to_ms: 0, ..x } } else { TrackAnalysis { intro_grid_from_ms: 0, intro_grid_to_ms: 0, ..x } };
    let bars = super::end_meter(a, meter) as usize;
    let curve = Curve::of(beats);
    let from_curve = |c: &Curve| curve_grid(a, outro, c, confidence, stability, bars, CURVE_GRID_BARS * bars);
    let mut measured = with_grid(a, bpm, confidence, offset, stability, phase, meter);
    let models = source >= super::beats::GRID_CHECKED;
    if let Some(m) = measured.take_if(|m| grid_ok(m)) {
        // Beats that wander off one tempo themselves say nothing of its level.
        let level = curve.as_ref().filter(|c| models && c.steady(bars)).and_then(|c| Some((c, other_level(m.bpm, 60_000.0 / c.period(!outro, CURVE_GRID_BARS * bars))?)));
        let (end, by) = match level {
            None => (m, Gridded::Measured),
            Some((c, Level::Octave)) if confirms_bars(&m, c, outro) => (m, Gridded::Measured),
            Some((c, level)) => match (c.holds(bars).then(|| from_curve(c)).flatten(), level) {
                (Some(w), _) => (w, Gridded::Beats),
                (None, Level::Octave) => (m, Gridded::Measured),
                (None, Level::ThreeTwo) => (unspanned(TrackAnalysis { bpm_confidence: 0.0, stability: 0.0, ..m }), Gridded::Measured),
            },
        };
        return (end, by, curve);
    }
    let (end, by) = match &curve {
        Some(c) => match c.held(!outro, bars).and_then(|c| from_curve(&c)) {
            Some(w) => (w, Gridded::Beats),
            None => (unspanned(TrackAnalysis { bpm_confidence: 0.0, stability: 0.0, ..measured.unwrap_or_else(|| a.clone()) }), Gridded::Measured),
        },
        None => (measured.unwrap_or_else(|| unspanned(a.clone())), Gridded::Measured),
    };
    (end, by, curve)
}

/// `a` gridded at one end by the beats of `c`, over the stretch they span, at the tempo of the `over` nearest the edge.
fn curve_grid(a: &TrackAnalysis, outro: bool, c: &Curve, confidence: f32, stability: f32, bars: usize, over: usize) -> Option<TrackAnalysis> {
    let (bpm, at, phase) = c.grid(!outro, over, bars);
    let mut span = (c.points[0].heard_ms.round() as i64, c.points[c.points.len() - 1].heard_ms.round() as i64);
    let first_bar = (span.0 - a.silence_start_ms) as f64 <= bars as f64 * 60_000.0 / bpm;
    if !outro && (first_bar || counts_back(a, span.0, 60_000.0 / bpm)) {
        span.0 = a.silence_start_ms.max(1);
    }
    let w = with_grid(a, bpm, confidence.max(MIN_BPM_CONFIDENCE), at, stability.max(MIN_STABILITY), phase, bars as i32)?;
    Some(if outro { TrackAnalysis { outro_grid_from_ms: span.0, outro_grid_to_ms: span.1, ..w } } else { TrackAnalysis { intro_grid_from_ms: span.0, intro_grid_to_ms: span.1, ..w } })
}

/// The other stretches an end of `a` can be mixed on, each gridded by its own beats alone: a band that drifts, a tracker
/// that slips half a beat or a bar without a beat breaks an end in two, and the mix may want either. None where one
/// grid holds all through. `evened`: first the whole of it at the one tempo its beats scatter around.
fn other_grids(a: &TrackAnalysis, outro: bool, evened: bool) -> Vec<TrackAnalysis> {
    let (beats, meter, from, to) = if outro {
        (&a.outro_beats, a.outro_beats_per_bar, a.outro_grid_from_ms, a.outro_grid_to_ms)
    } else {
        (&a.intro_beats, a.intro_beats_per_bar, a.intro_grid_from_ms, a.intro_grid_to_ms)
    };
    if grid_ok(a) && (from, to) == (0, 0) {
        return Vec::new();
    }
    let bars = super::end_meter(a, meter) as usize;
    let mut found = Vec::new();
    for piece in super::curve::pieces(beats) {
        let Some(curve) = Curve::of(piece) else { continue };
        for c in curve.held_runs(!outro, bars) {
            let (first, last) = (c.points[0].heard_ms, c.points[c.points.len() - 1].heard_ms);
            // Most of it the grid already in use.
            if grid_ok(a) && last.min(to as f64) - first.max(from as f64) > 0.8 * (last - first) {
                continue;
            }
            let own: Vec<crate::types::Beat> = beats.iter().filter(|b| (first..=last).contains(&(b.at_ms as f64))).copied().collect();
            let unspanned = TrackAnalysis { bpm_confidence: 0.0, ..a.clone() };
            found.extend(curve_grid(&unspanned, outro, &c, MIN_BPM_CONFIDENCE, MIN_STABILITY, bars, CURVE_GRID_BARS * bars).map(|g| if outro { TrackAnalysis { outro_beats: own, ..g } } else { TrackAnalysis { intro_beats: own, ..g } }));
        }
    }
    if outro {
        found.reverse();
    }
    if evened {
        let whole = super::curve::pieces(beats).max_by_key(|x| x.len()).and_then(|x| Curve::evened(x, bars)).and_then(|c| {
            let g = curve_grid(&TrackAnalysis { bpm_confidence: 0.0, ..a.clone() }, outro, &c, MIN_BPM_CONFIDENCE, MIN_STABILITY, bars, c.points.len())?;
            Some(if outro { TrackAnalysis { outro_beats: c.beats(), ..g } } else { TrackAnalysis { intro_beats: c.beats(), ..g } })
        });
        found.splice(0..0, whole);
    }
    found.truncate(OTHER_GRIDS);
    found
}

/// Other stretches tried at each end, those nearest the mix first.
const OTHER_GRIDS: usize = 3;

/// Whether the beat that starts at `from` ms, one every `beat` ms, counts back through what comes before it: music with
/// no beat to follow, a synth or a riff before the drums, what few beats were heard in it falling on the count.
fn counts_back(b: &TrackAnalysis, from: i64, beat: f64) -> bool {
    let beats = ((from - b.silence_start_ms) as f64 / beat).round();
    let before = &b.intro_beats[..b.intro_beats.partition_point(|x| x.at_ms < from)];
    (4.0..=COUNTED_BACK_MS / beat).contains(&beats)
        && before.len() as f64 <= 0.4 * beats
        && before.iter().all(|x| {
            let n = (from - x.at_ms) as f64 / beat;
            (n - n.round()).abs() <= 0.15
        })
}

/// The longest opening counted back through: at the tempo of the beats after it, a percent off is a tenth of a second.
const COUNTED_BACK_MS: f64 = 16_000.0;

/// The outgoing song, gridded over its last seconds, and the curve through its last beats. Gridded over the whole
/// song, the end's span says nothing.
pub(super) fn at_end(a: &TrackAnalysis) -> (TrackAnalysis, Gridded, Option<Curve>) {
    end_grid(a, true)
}

/// The incoming song, gridded over its first seconds, a spoken opening ([`spoken_head`]) taken as silence: its music
/// starts where the band comes in, its singing where it first sings after that.
pub(super) fn at_start(b: &TrackAnalysis) -> (TrackAnalysis, Gridded) {
    let (mut g, gridded, _) = end_grid(b, false);
    if let Some((band, sung)) = spoken_head(&g) {
        g.silence_start_ms = band;
        g.mixramp_start_ms = g.mixramp_start_ms.max(band);
        if g.vocal_end_ms > 0 && g.vocal_start_ms < band {
            g.vocal_start_ms = sung;
        }
    }
    (g, gridded)
}

/// An opening spoken over no band, as a live recording's talk to the crowd or a count-in: bars with no lows and voice
/// in them, the voice stopping as the band comes in, within [`MAX_SKIP_MS`]. Where the band comes in, ms, and where
/// the singing starts after it (past the opening's bars when none of them is sung). A sung opening sings on as the
/// band comes in, so it is not one.
fn spoken_head(b: &TrackAnalysis) -> Option<(i64, i64)> {
    let bar = bar_ms(b) as i64;
    let bars: Vec<&crate::types::BarProfile> = b.intro_bars.iter().filter(|x| x.start_ms + bar > b.silence_start_ms).collect();
    let band = bars.iter().position(|x| x.low_db >= BAND_LOW_DB).filter(|&i| i > 0)?;
    let head = &bars[..band];
    let spoken = head.iter().all(|x| x.low_db <= SPOKEN_LOW_DB) && head.iter().any(|x| x.voice >= SPOKEN_VOICE);
    let stops = bars[band..].iter().take(2).all(|x| x.voice <= SPOKEN_AFTER);
    let at = bars[band].start_ms;
    if !spoken || !stops || at - b.silence_start_ms > MAX_SKIP_MS || (!b.vocals.is_empty() && b.vocal_start_ms < at) {
        return None;
    }
    let sung = bars[band..].iter().find(|x| x.voice >= SPOKEN_VOICE).map_or(bars[bars.len() - 1].start_ms + bar, |x| x.start_ms);
    Some((at, sung))
}

/// A band's bar: its lows at least this loud against the song's, dB; a spoken opening's lows at most this, its voice
/// at least this share, and the bars after it at most this one.
const BAND_LOW_DB: f32 = -6.0;
const SPOKEN_LOW_DB: f32 = -18.0;
const SPOKEN_VOICE: f32 = 0.4;
const SPOKEN_AFTER: f32 = 0.1;

/// Whether a machine's count goes on through `[from, to)` ms where its beat is not heard: nothing heard there, of `stored`
/// beats outside the steady run `kept`, falls off it.
fn counts_on(x: &TrackAnalysis, stored: &[crate::types::Beat], kept: &[crate::types::Beat], from: f64, to: f64) -> bool {
    let beat = 60_000.0 / x.bpm;
    let steady = kept.first().zip(kept.last()).map_or(0..0, |(a, b)| a.at_ms..b.at_ms + 1);
    x.stability >= MACHINE_STABILITY && stored.iter().filter(|b| b.sure && (from..to).contains(&(b.at_ms as f64)) && !steady.contains(&b.at_ms)).all(|b| {
        let n = (b.at_ms as f64 - x.beat_offset_ms) / beat;
        (n - n.round()).abs() <= COUNT_SLACK
    })
}

/// How far off the count a beat is still on it, beats.
const COUNT_SLACK: f64 = 0.15;

/// This many beats heard on attacks past the steady ones: the band plays on at a tempo of its own.
const PLAYING_BEATS: usize = 3;

/// Whether `[from, to)` ms of an end lies where its beats were measured and held up, `kept` of its `stored` ones (the
/// steady run once cleaned), within `slack` (a bar: where the beats stop with the music, its last one comes up to a
/// bar before its end) or a quarter of it where stored beats go on unsteady, what is outside them beatless bars or
/// `silent`; an end that stored no beats passes.
fn measured_or_beatless(bars: &[crate::types::BarProfile], stored: &[crate::types::Beat], kept: &[crate::types::Beat], from: f64, to: f64, slack: f64, silent: impl Fn(f64, f64) -> bool) -> bool {
    let (Some(s0), Some(s1)) = (stored.first(), stored.last()) else { return true };
    let (first, last) = kept.first().zip(kept.last()).map_or((f64::MAX, f64::MIN), |(f, l)| (f.at_ms as f64, l.at_ms as f64));
    let beatless = |g0: f64, g1: f64| {
        // A quiet ending can still keep time while it slows down.
        if stored.iter().filter(|b| b.sure && (g0..g1).contains(&(b.at_ms as f64))).count() >= PLAYING_BEATS {
            return false;
        }
        let inside: Vec<_> = bars.iter().filter(|b| (b.start_ms as f64) < g1 && b.start_ms as f64 + slack > g0).collect();
        silent(g0, g1) || (!inside.is_empty() && inside.iter().all(|b| moves::beatless(b) || b.level_db < moves::AUDIBLE_DB))
    };
    let past = |unsteady: bool| if unsteady { 0.25 * slack } else { slack };
    let (before, after) = if first <= last {
        ((from, first - past((s0.at_ms as f64) < first)), (last + past((s1.at_ms as f64) > last), to))
    } else {
        ((from, to), (to, to))
    };
    [before, after].into_iter().all(|(g0, g1)| g1 <= g0 || beatless(g0, g1))
}

/// Where the outgoing song's fade-out from `t` (ms) is still heard, when it fades out: every bar from the one at `t`
/// no louder than the one before (but for [`FADE_RISE_DB`]), down to [`FADE_HEARD_DB`] against the song or to its
/// last bar, falling [`FADE_MIN_DB`] at least. A studio fade is the band playing on, quieter: its grid carries on through it.
fn fades_out(a: &TrackAnalysis, t: f64) -> Option<f64> {
    let bars = &a.outro_bars;
    let i = bars.iter().rposition(|b| b.start_ms as f64 <= t)?;
    let top = bars[i].level_db;
    let mut prev = top;
    for b in &bars[i + 1..] {
        if b.level_db < FADE_HEARD_DB {
            return (top - prev >= FADE_MIN_DB).then_some(b.start_ms as f64);
        }
        if b.level_db > prev + FADE_RISE_DB {
            return None;
        }
        prev = prev.min(b.level_db);
    }
    // Faded to the end of the song.
    let last = bars.last()?;
    (top - prev >= FADE_MIN_DB).then_some(last.start_ms as f64 + bar_ms(a))
}

/// A fade-out: bars rising no more than this, dB, falling this far at least before they turn too quiet to mix over.
const FADE_RISE_DB: f32 = 1.0;
const FADE_MIN_DB: f32 = 6.0;
const FADE_HEARD_DB: f32 = -18.0;

/// Whether song time `from` to `to` lies in the stretch `(start, end)` ms an end's grid holds over (both 0: all of
/// it), give or take half a `beat`.
fn in_grid((start, end): (i64, i64), from: f64, to: f64, beat: f64) -> bool {
    end <= 0 || (from >= start as f64 - 0.5 * beat && to <= end as f64 + 0.5 * beat)
}

/// The analysis BPM, halved or doubled when that lands within 4 % of the tag BPM.
fn bpm_with_tag(analysis: f64, tag: f32) -> f64 {
    if !(analysis > 0.0 && analysis.is_finite()) {
        return analysis;
    }
    let tag = tag as f64;
    if !(tag > 0.0 && tag.is_finite()) {
        return analysis;
    }
    let mut best = analysis;
    let mut best_err = (analysis - tag).abs() / tag;
    for c in [analysis, analysis * 2.0, analysis / 2.0] {
        let err = (c - tag).abs() / tag;
        if err < best_err {
            best = c;
            best_err = err;
        }
    }
    if best_err <= 0.04 {
        best
    } else {
        analysis
    }
}

fn music_end(a: &TrackAnalysis, duration: i64) -> i64 {
    if a.silence_end_ms > a.silence_start_ms && a.silence_end_ms <= duration {
        a.silence_end_ms
    } else {
        duration
    }
}

/// A short hidden recording already consumes part of the skip budget.
/// Only trust a marked exit that agrees with the gap and the last word.
fn hidden_track(a: &TrackAnalysis, duration: i64) -> Option<(f64, f64)> {
    if a.gap_ms <= 0 || a.exit_ms != a.gap_ms || a.vocal_end_ms > a.gap_ms { return None; }
    let ending = Ending::of(a, duration);
    ending.gap.filter(|&(start, end)| end - start >= super::LONG_GAP_MS as f64 && ending.leave(0.0) == start)
}

/// The end of the outgoing song: where its music ends, a long silence inside it, and where a mix may leave.
/// Skipped silence costs nothing against `MAX_SKIP_MS`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ending {
    /// End of the last audible music, ms.
    pub music_end: f64,
    /// The long silence inside the music, when there is one.
    pub gap: Option<(f64, f64)>,
    /// Where to leave: a closing breakdown or the gap before a hidden track; else `music_end`.
    pub exit: f64,
    /// `exit` starts a closing breakdown (music, not a gap).
    pub breakdown: bool,
    /// `exit` is the last word of a line sung into the breakdown, not where the song's music breaks off: no stop.
    pub sung_into: bool,
    /// Where its music stops cold.
    pub stop: Option<f64>,
}

impl Ending {
    pub fn of(a: &TrackAnalysis, duration: i64) -> Ending {
        let music_end = music_end(a, duration) as f64;
        let gap = (a.gap_ms > a.silence_start_ms && a.gap_end_ms > a.gap_ms && a.gap_end_ms as f64 <= music_end)
            .then_some((a.gap_ms as f64, a.gap_end_ms as f64));
        // A drum stop can leave a final word exposed in the ring-out.
        let stop = (a.stop_ms > a.silence_start_ms && a.stop_ms as f64 <= music_end && (a.vocals.is_empty() || a.vocal_end_ms <= a.stop_ms))
            .then_some(a.stop_ms as f64);
        let mut e = Ending { music_end, gap, exit: music_end, breakdown: false, sung_into: false, stop };
        // Without a closing breakdown or a hidden track, a cold stop is where to leave, its ring-out the breakdown.
        let exit = if a.exit_ms > a.silence_start_ms { a.exit_ms as f64 } else { stop.unwrap_or(0.0) };
        // A closing breakdown the song sings a last line into (up to two bars) is left after its last word, not over
        // it; singing found all through it is the breakdown itself. After a cold stop, nothing is sung: what reads as
        // a voice there is its ring.
        let sung = a.vocal_end_ms as f64 - exit;
        let sung_into = a.exit_ms > a.silence_start_ms && a.vocal_end_ms > 0 && sung > 0.0
            && (sung <= SUNG_INTO_EXIT_BARS * bar_ms(a) || !a.vocals.is_empty());
        let x = if sung_into { a.vocal_end_ms as f64 } else { exit };
        if exit > a.silence_start_ms as f64 && x < music_end {
            (e.exit, e.sung_into) = (x, sung_into);
            e.breakdown = gap.is_none_or(|(g0, _)| (g0 - x).abs() > 1.0);
        }
        e
    }

    /// The ring-out after the song's stop, ms: a closing breakdown short enough to be its last hit or chord dying away.
    pub fn ring_out(&self) -> Option<f64> {
        let ring = self.music_end - self.exit;
        (self.breakdown && !self.sung_into && ring <= RING_OUT_MS).then_some(ring)
    }

    /// Music (not silence) after `heard_end`, ms.
    pub fn skipped(&self, heard_end: f64) -> f64 {
        let total = (self.music_end - heard_end).max(0.0);
        let silent = self.gap.map_or(0.0, |(g0, g1)| (g1 - g0.max(heard_end)).max(0.0));
        (total - silent).max(0.0)
    }

    /// The exit when the music after it fits the cap plus `slack` (a mix tail heard after the swap), else the
    /// end of the music.
    pub fn leave(&self, slack: f64) -> f64 {
        if self.skipped(self.exit) <= MAX_SKIP_MS as f64 + slack {
            self.exit
        } else {
            self.music_end
        }
    }

    /// Silence (the gap, or after the music) inside `[t0, t1)`, ms.
    pub fn silence(&self, t0: f64, t1: f64) -> f64 {
        let over = |a: f64, b: f64| (t1.min(b) - t0.max(a)).max(0.0);
        self.gap.map_or(0.0, |(g0, g1)| over(g0, g1)) + over(self.music_end, f64::MAX)
    }

    /// The closing breakdown inside `[t0, t1)`, ms.
    pub fn coda(&self, t0: f64, t1: f64) -> f64 {
        if !self.breakdown {
            return 0.0;
        }
        let end = self.gap.map_or(self.music_end, |(g0, _)| if g0 > self.exit { g0 } else { self.music_end });
        (t1.min(end) - t0.max(self.exit)).max(0.0)
    }
}

/// Bars of a closing breakdown a last line may run into.
const SUNG_INTO_EXIT_BARS: f64 = 2.0;

/// The longest closing breakdown that is a song's stop ringing out rather than a coda, ms.
const RING_OUT_MS: f64 = 6_000.0;

/// A song that stops cold ends on its stop when the pair cannot blend: the next song starts there at once, under the
/// ring-out, rather than over a fade of the bars before it.
fn on_its_stop(a: &TrackAnalysis, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, why_not: &str) -> Option<TransitionPlan> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let ending = Ending::of(a, out_dur);
    let ring = ending.ring_out()?;
    let dur = (ring.round() as i64).min(max_len);
    if dur < MIN_FADE_MS {
        return None;
    }
    let in_start = moves::music_start(b, in_dur);
    let mut p = blank(TransitionKind::MixRampFade, ending.exit.round() as i64, in_start, dur, String::new());
    p.in_fade_end_ms = MIN_FADE_MS;
    p.in_gain_db = loudness_trim(Some(a), b, s);
    let tail = if why_not.is_empty() { String::new() } else { format!(" ({why_not})") };
    p.reason = format!("on its stop, the next song under the ring-out{tail}");
    Some(p)
}

/// `b` turned up or down to `lufs`, its opening's levels with it.
fn level_to(b: &mut TrackAnalysis, lufs: f32) {
    if lufs <= -60.0 || b.lufs <= -60.0 {
        return;
    }
    let by = lufs - b.lufs;
    if let Some(head) = &mut b.head {
        // Half decibels below full scale.
        head.levels.iter_mut().chain(&mut head.mids).chain(&mut head.highs).chain(&mut head.parts).for_each(|l| *l = (f32::from(*l) - 2.0 * by).round().clamp(0.0, 255.0) as u8);
    }
    b.lufs = lufs;
}

fn loudness_trim(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings) -> f32 {
    match (a, b) {
        (Some(a), Some(b)) if s.match_loudness => loudness_gap(a, b),
        _ => 0.0,
    }
}

fn loudness_gap(a: &TrackAnalysis, b: &TrackAnalysis) -> f32 {
    if a.lufs > -60.0 && b.lufs > -60.0 { (a.lufs - b.lufs).clamp(-9.0, 9.0) } else { 0.0 }
}

/// How the two tracks sound together, from the stored overlap windows.
#[derive(Clone, Copy)]
struct Verdict {
    /// Two vocals, or confident keys far apart: do not blend.
    clash: bool,
    cause: &'static str,
    /// A large loudness or brightness gap: keep the overlap short.
    shorten: bool,
    short_cause: &'static str,
}

/// Key confidence a key is trusted at.
pub const KEY_MIN_CONFIDENCE: f32 = 0.4;
/// Confident keys this far apart on the Camelot wheel do not blend.
const KEY_FAR: i32 = 4;
const KEYS_FAR: &str = "keys far apart";
/// Bars at a song's end and start whose singing makes them sung, for the pair gate.
const SUNG_BARS: f64 = 8.0;
/// Loudness gap that shortens an overlap, dB.
const LOUD_GAP_DB: f32 = 6.0;
/// Brightness ratio (octaves of centroid) that counts as a timbre mismatch.
const TIMBRE_OCTAVES: f64 = 1.0;

const VOCALS_OVERLAP: &str = "vocals overlap";
const OVERLAP_NOTE: &str = ", vocals overlap";
const TIMBRE_MISMATCH: &str = "timbre mismatch";
/// Incoming voice-band cut while the outgoing song sings: 18 dB at 1 kHz, about 6 dB at 500 Hz and 2 kHz.
const VOCAL_DUCK_DB: f32 = -18.0;
/// The incoming mids let down under the outgoing song where nobody sings in them, as a DJ turns the knob: a guitar cut as
/// deep as a second voice sounds hollow.
const MIDS_DOWN_DB: f32 = -6.0;
/// A line this short before the landing is a pickup to it, ms.
const PICKUP_MS: f64 = 2_500.0;
pub(super) const VOCAL_DUCK_HZ: f32 = 1_000.0;
/// How long the band takes to come back.
pub(super) const VOCAL_RELEASE_MS: i64 = 1_200;
/// The high-pass that thins the outgoing voice after the swap, over the rest of the mix.
pub(super) const VOCAL_HP_FROM_HZ: f32 = 200.0;
pub(super) const VOCAL_HP_TO_HZ: f32 = 2_000.0;

/// Two voices over a plain fade: duck the incoming voice band through the first half.
fn separate_in_fade(p: &mut TransitionPlan, s: &AutoMixSettings, sung_both: bool) {
    if !sung_both || !s.filter_effects || p.duration_ms < 2 * MIN_FADE_MS {
        return;
    }
    p.vocal_duck = Some(VocalDuck { until_ms: p.duration_ms / 2, release_ms: (p.duration_ms / 4).min(VOCAL_RELEASE_MS), db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
    p.reason += OVERLAP_NOTE;
}

// A spoken or harmonized answer can fall below the voice detector while the
// band fades. Use the last change in the music only while the bar is still
// audible. A full-volume instrumental outro doesn't need this extra room.
fn quiet_answer(a: &TrackAnalysis) -> bool {
    a.stop_ms == 0 && a.gap_ms == 0 && a.mixramp_end_ms > a.exit_ms
        && (1..=12_000).contains(&(a.exit_ms - a.vocal_end_ms))
        && moves::bar_at(&a.outro_bars, a.exit_ms as f64)
            .is_some_and(|b| (FADE_HEARD_DB..=-FADE_MIN_DB).contains(&b.level_db))
}

/// Audio alone can miss a quiet reply. Leave a bar before the next singer,
/// or two bars after a nearby drum exit where the voice can carry on alone.
/// Timed words already tell us where the line ends.
fn vocal_release(a: &TrackAnalysis) -> i64 {
    let last = a.vocal_end_ms;
    if last == 0 || !a.vocals.is_empty() {
        return last;
    }
    let bar = bar_ms(a).round() as i64;
    let release = if a.exit_ms > 0 && (last - MIN_FADE_MS..=last + 2 * bar).contains(&a.exit_ms) {
        a.exit_ms + 2 * bar
    } else if quiet_answer(a) {
        a.exit_ms + bar
    } else if a.silence_end_ms - last <= 4 * bar {
        last + bar
    } else {
        return last;
    };
    let mut end = a.silence_end_ms;
    for limit in [a.stop_ms, a.mixramp_end_ms, a.gap_ms] {
        if limit > 0 {
            end = end.min(limit);
        }
    }
    release.min(end).max(last)
}

/// A drop in level can be the band leaving a singer exposed. Require
/// a beat of voice over the last two bars to distinguish it from a ring-out.
fn fading_vocal(a: &TrackAnalysis) -> bool {
    if !a.vocals.is_empty() || a.vocal_end_ms <= 0 || a.mixramp_end_ms <= 0 || a.gap_ms > 0 || a.stop_ms > 0 {
        return false;
    }
    let bar = bar_ms(a);
    if a.vocal_end_ms + (bar as i64) < a.mixramp_end_ms {
        return false;
    }
    let beats = bar_beats(a) as f64;
    let at = a.vocal_end_ms as f64 - bar / beats;
    let voice = |t| moves::bar_at(&a.outro_bars, t).filter(|b| b.level_db >= -25.0).map_or(0.0, |b| b.voice);
    (voice(at) + voice(at - bar)) * beats as f32 >= 1.0
}

// A quiet answer after the drums leave can escape the voice detector.
// Keep the dry deck open through the same margin we use for the faders.
fn through_line(a: &TrackAnalysis) -> i64 {
    if !a.vocals.is_empty() {
        return a.vocal_end_ms;
    }
    if a.vocal_end_ms > 0 && a.exit_ms >= a.vocal_end_ms && a.stop_ms == 0
        && a.mixramp_end_ms - a.exit_ms > 2 * bar_ms(a) as i64 && !a.outro_bars.is_empty()
    {
        return vocal_release(a);
    }
    if fading_vocal(a) { a.vocal_end_ms } else { 0 }
}

/// A plain fade out of a song still singing once it would fall: the song holds until its last line ends, then falls
/// over what is left, a bar at least (where the fade runs to the song's own end, only what the song has left after
/// its last word: the song ends itself), as the incoming song, risen under it, takes over; that one's voice band is cut
/// until then so the line stays clear, and the outgoing song is darkened only once it has sung. A line sung past the
/// fade's end lengthens it, within `max_len`.
fn hold_through_line(
    p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>,
    s: &AutoMixSettings, max_len: i64, release: i64,
) {
    let Some(a) = a.filter(|a| a.vocal_end_ms > 0) else {
        return;
    };
    let to_its_end = p.out_start_ms + p.duration_ms >= a.silence_end_ms - MIN_FADE_MS;
    let bar = bar_ms(a).round() as i64;
    let room = (a.silence_end_ms - p.out_start_ms).min(max_len);
    let sung = release - p.out_start_ms;
    // A voice estimate can run into the reverb after the band turns
    // quiet. Keep the audible part of that line even if there is no
    // room for a full bar after it. Don't lengthen into the quiet tail.
    let fading = fading_vocal(a);
    let audible = !fading && a.vocals.is_empty() && !a.outro_bars.is_empty()
        && a.mixramp_end_ms > p.out_start_ms + p.duration_ms && release >= a.mixramp_end_ms;
    let room = if audible { room.min(a.mixramp_end_ms - p.out_start_ms + MIN_FADE_MS) } else { room };
    let flexible = fading || !a.vocals.is_empty() || release > a.vocal_end_ms || audible;
    let fall = if to_its_end { MIN_FADE_MS } else if flexible { bar.min(room - sung).max(MIN_FADE_MS) } else { bar };
    if fading || !a.vocals.is_empty() || (!to_its_end && (sung + fall <= room || flexible)) {
        p.lengthen((sung + fall).min(room));
    }
    let hold = sung.min(p.duration_ms - fall);
    let end = p.out_fade_end_ms.max(hold + fall);
    // When the line runs right up to the end of the fade, a full bar
    // can put the next singer over it. Keep the same end and start later.
    let hold = b.and_then(|b| voice_crossfade_ms(a, b, p.in_start_ms))
        .map_or(hold, |cross| hold.max(sung.min(end - cross)));
    if hold <= p.out_fade_start_ms {
        return;
    }
    (p.out_fade_start_ms, p.out_fade_end_ms) = (hold, end);
    if let Some(l) = p.low_pass.as_mut() {
        (l.start_ms, l.end_ms) = (l.start_ms.max(hold), l.end_ms.max(p.out_fade_end_ms));
    }
    if s.filter_effects && p.vocal_duck.is_none_or(|d| d.until_ms < hold) {
        p.vocal_duck = Some(VocalDuck { until_ms: hold, release_ms: (p.duration_ms - hold).min(hold).min(VOCAL_RELEASE_MS), db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
    }
    p.reason += ", held through its last line";
}

/// If the next song opens with a sustained voice, allow one beat together
/// after its pickup. A soft entrance still needs time to fade in. Skip this
/// estimate when either track has timed words.
fn voice_crossfade_ms(a: &TrackAnalysis, b: &TrackAnalysis, cue: i64) -> Option<i64> {
    if !a.vocals.is_empty() || !b.vocals.is_empty() || b.vocal_end_ms <= cue {
        return None;
    }
    let pickup = (b.vocal_start_ms - cue).max(0);
    let voice = b.intro_bars.first()?.voice * bar_beats(b) as f32;
    if pickup > bar_ms(b) as i64 || voice < 1.0 || !sung_ending(a) {
        return None;
    }
    let beat = (bar_ms(a) / bar_beats(a) as f64).round() as i64;
    Some((pickup + beat.clamp(400, 600)).max(900))
}

/// A plain fade's voices and bass.
fn shape_fade(mut p: TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings, sung_both: bool, max_len: i64) -> TransitionPlan {
    separate_in_fade(&mut p, s, sung_both);
    let pickup = b.filter(|b| b.vocal_end_ms > 0).map(|b| (b.vocal_start_ms - p.in_start_ms).max(0));
    let release = a.map_or(0, |a| {
        let near_exit = a.exit_ms > 0 && (a.exit_ms - a.vocal_end_ms).abs() <= 2 * bar_ms(a) as i64;
        if pickup.is_some_and(|t| t < p.duration_ms) {
            vocal_release(a).max(bridge::held_note(a).unwrap_or_default())
        } else if near_exit || quiet_answer(a) {
            vocal_release(a)
        } else {
            a.vocal_end_ms
        }
    });
    hold_through_line(&mut p, a, b, s, max_len, release);
    // Keep the instrumental part of the opening under the last line. Delay the deck itself
    // so the first word still plays, even with the filters switched off.
    if let Some(pickup) = pickup.filter(|_| release > 0) {
        let until = release - p.out_start_ms;
        // An audio-only pickup can begin just before the detected onset.
        let margin = if b.is_some_and(|b| b.vocals.is_empty() && !b.intro_bars.is_empty()) { MIN_FADE_MS / 2 } else { 0 };
        let delay = (until + margin - pickup).min(p.out_fade_start_ms);
        if delay > 0 {
            p.in_delay_ms = delay;
            p.in_fade_start_ms = delay;
            // The first syllable needs at least the midpoint of the fade. Release
            // the voice filter over the instrumental pickup, before the word.
            let rise = p.in_fade_end_ms.min((2 * pickup).max(MIN_FADE_MS));
            p.in_fade_end_ms = (rise + delay).min(p.out_fade_end_ms);
            if let Some(duck) = p.vocal_duck.as_mut().filter(|_| delay + pickup >= until) {
                duck.until_ms = duck.until_ms.min(delay + pickup);
                duck.release_ms = duck.release_ms.min(duck.until_ms);
            }
        }
    }
    hand_over_bass_in_fade(&mut p, s);
    p
}

/// A plain fade in the DJ style: the bass changes hands once where the fades cross, over an eighth of the fade, so
/// two kicks that are not beat-matched thud together only while one gives way.
fn hand_over_bass_in_fade(p: &mut TransitionPlan, s: &AutoMixSettings) {
    if !s.bass_swap || !profile(s.style).fade_swap || p.duration_ms < FADE_SWAP_MIN_MS {
        return;
    }
    let (from, to) = (p.in_fade_start_ms.max(p.out_fade_start_ms), p.in_fade_end_ms.min(p.out_fade_end_ms));
    let len = (p.duration_ms / 8).clamp(FADE_SWAP_MS.0, FADE_SWAP_MS.1);
    let at = ((from + to.max(from)) / 2 - len / 2).clamp(0, p.duration_ms - len);
    p.bass_swap = Some(BassSwap { at_ms: at, len_ms: len, cut_hz: BASS_CUT_HZ });
    p.reason += ", the bass handed over";
}

/// A plain fade this long or longer hands the bass over, in this many ms at least and at most.
const FADE_SWAP_MIN_MS: i64 = 2_000;
const FADE_SWAP_MS: (i64, i64) = (500, 2_000);

/// A bar of `a`, ms; two seconds without a tempo.
pub(super) fn bar_ms(a: &TrackAnalysis) -> f64 {
    if a.bpm > 0.0 && a.bpm.is_finite() { 60_000.0 / a.bpm * bar_beats(a) as f64 } else { 2_000.0 }
}

/// Three confirmed beats establish two intervals even when the
/// tempo estimate for the rest of the ending was unreliable.
fn has_pulse(a: &TrackAnalysis, from: i64, to: i64) -> bool {
    a.outro_stability >= MIN_STABILITY || a.outro_beats.iter()
        .filter(|x| x.sure && (from..=to).contains(&x.at_ms)).nth(2).is_some()
}

/// The outgoing song still sings after its time `t`, ms.
fn sings_after(a: &TrackAnalysis, t: f64) -> bool {
    a.vocal_end_ms > 0 && a.vocal_end_ms as f64 > t
}

/// The incoming song sings before its time `t`, ms.
fn sings_before(b: &TrackAnalysis, t: f64) -> bool {
    b.vocal_end_ms > 0 && (b.vocal_start_ms as f64) < t
}

/// Both ends sung: the outgoing song's last bars before it leaves, and the incoming song's first.
fn sung_both_ends(a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) -> bool {
    sings_after(a, Ending::of(a, out_dur).leave(0.0) - SUNG_BARS * bar_ms(a)) && sings_before(b, b.silence_start_ms as f64 + SUNG_BARS * bar_ms(b))
}

fn pair_gate(a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) -> Verdict {
    let mut v = Verdict { clash: false, cause: "", shorten: false, short_cause: "" };
    if camelot_dist(a, b).is_some_and(|d| d >= KEY_FAR) {
        v.clash = true;
        v.cause = KEYS_FAR;
    } else if sung_both_ends(a, b, out_dur) {
        v.clash = true;
        v.cause = VOCALS_OVERLAP;
    }
    if a.lufs > -60.0 && b.lufs > -60.0 && (a.lufs - b.lufs).abs() > LOUD_GAP_DB {
        v.shorten = true;
        v.short_cause = "loudness gap";
    } else if a.outro_centroid > 0.0
        && b.intro_centroid > 0.0
        && (a.outro_centroid as f64 / b.intro_centroid as f64).log2().abs() > TIMBRE_OCTAVES
    {
        v.shorten = true;
        v.short_cause = TIMBRE_MISMATCH;
    }
    v
}

/// The fewest semitones that bring a clashing incoming key (trusted keys at least [`KEY_CLASH`] apart) next to the
/// outgoing one on the Camelot wheel, the nearer result first. Different modes cannot always
/// reach a compatible key within two semitones.
fn key_shift(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    if a.key_confidence.min(b.key_confidence) < KEY_MIN_CONFIDENCE {
        return notes_shift(a, b);
    }
    camelot_dist(a, b).filter(|d| *d >= KEY_CLASH)?;
    [1, -1, 2, -2]
        .into_iter()
        .filter_map(|s| key_distance(a.key, transposed_key(b.key, s)).filter(|d| *d <= 1).map(|d| (s, d)))
        .min_by_key(|&(s, d)| (s.abs(), d))
        .map(|(s, _)| s)
}

/// Protect a closing vocal from a conflicting accompaniment. The two
/// minute-long pitch profiles alone are too coarse to veto a drum blend.
fn spoils_chord(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, shift: i32) -> bool {
    let start = p.in_heard_ms() as f64;
    let end = p.out_heard_until_ms();
    if end <= start { return false; }
    let from = p.out_start_ms + p.out_heard_ms(start).round() as i64;
    let to = p.out_start_ms + p.out_heard_ms(end).round() as i64;
    let overlap = |lo, hi| hi > lo && hi > from && lo < to;
    if !overlap(a.vocal_start_ms, a.vocal_end_ms)
        || !a.vocals.is_empty() && !a.vocals.iter().any(|v| overlap(v.start_ms, v.end_ms)) {
        return false;
    }
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return false };
    harmony_fit(&tail.harmony, &head.harmony).is_some_and(|fit| fit >= NOTES_AGREE)
        && harmony_fit(&tail.harmony, &transposed_notes(&head.harmony, shift)).is_some_and(|fit| fit < NOTES_RUB)
}

/// The same by the notes the two ends play, where a key is not sure: the shift that makes two that rub go together.
fn notes_shift(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    let (tail, head) = (&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony);
    let own = harmony_fit(tail, head).filter(|&f| f < NOTES_RUB)?;
    [1, -1, 2, -2]
        .into_iter()
        .filter_map(|st| Some((st, harmony_fit(tail, &transposed_notes(head, st))? - NOTES_SHIFT_COST * f64::from(i32::abs(st)))))
        .max_by(|x, y| x.1.total_cmp(&y.1))
        .filter(|&(_, fit)| fit >= NOTES_AGREE && fit - own >= NOTES_AGREE)
        .map(|(st, _)| st)
}

/// Twelve notes from C, `st` semitones up.
fn transposed_notes(notes: &[f32], st: i32) -> Vec<f32> {
    let n = notes.len() as i32;
    (0..n).map(|i| notes[(i - st).rem_euclid(n) as usize]).collect()
}

/// `b` as it plays `st` semitones up: its key and its opening's notes.
fn transposed(b: &TrackAnalysis, st: i32) -> TrackAnalysis {
    let mut keyed = TrackAnalysis { key: transposed_key(b.key, st), ..b.clone() };
    if let Some(head) = &mut keyed.head {
        head.harmony = transposed_notes(&head.harmony, st);
    }
    keyed
}

/// What two ends moved into one key have in common at least ([`harmony_fit`]), about two steps on the Camelot wheel, and
/// what a further shift has to win by.
const NOTES_AGREE: f64 = 0.3;
const NOTES_SHIFT_COST: f64 = 0.05;

/// Beats of the incoming song a key shift takes to glide back per semitone: slowly enough not to sound like a sag.
const KEY_RAMP_BEATS: f64 = 32.0;

/// Play in a compatible key only when the return to the recorded pitch fits before the first
/// line. It starts after the tail and follows the incoming deck's clock through loops and bends.
fn in_key(p: &mut TransitionPlan, st: i32, b: &TrackAnalysis, duration: i64, style: MixStyle) -> bool {
    let Some(ramp_ms) = key_returns(p, f64::from(st), b, duration, style) else { return false };
    p.in_key = Some(KeyShift { semitones: st as f32, ramp_ms });
    p.reason += &format!(", in key: {st:+} semitone{}", if st.abs() == 1 { "" } else { "s" });
    true
}

/// How long the incoming song takes to glide back from `st` semitones off after `p`, ms, where it is back in its
/// own key in time ([`in_key`]).
fn key_returns(p: &TransitionPlan, st: f64, b: &TrackAnalysis, duration: i64, style: MixStyle) -> Option<i64> {
    if !b.bpm.is_finite() || b.bpm <= 0.0 {
        return None;
    }
    let ramp_ms = (KEY_RAMP_BEATS * st.abs() * 60_000.0 / b.bpm).round() as i64;
    let restored = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64 + ramp_ms as f64);
    // Reserve the last third for the next mix, plus a bar to settle. Once the actual
    // outgoing cue is known the engine can end the glide earlier if it needs to.
    let ending = Ending::of(b, duration);
    let reserve = (duration / 3).min(60_000);
    if ending.skipped(restored + bar_ms(b)) < reserve as f64 {
        return None;
    }
    // A slow return still changes the singer's register throughout the
    // opening verse. Reserve a beat for pickups ahead of timed lyrics.
    // Back up missing or late lyric boundaries with the measured lead.
    let safe = restored + if style == MixStyle::Dj { 60_000.0 / b.bpm } else { 0.0 };
    if sings_before(b, safe) || (style == MixStyle::Dj && (b.vocals.iter().any(|v| (v.start_ms as f64) < safe)
        || moves::lead_from(b, p.in_start_ms).is_some_and(|t| (t as f64) < safe))) {
        return None;
    }
    // A synth can play in the matched key, but a slow bend back to
    // concert pitch is exposed if its lead continues past the handoff.
    let return_at = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64);
    if b.vocal_end_ms == 0 && b.intro_bars.iter().any(|bar| {
        let start = bar.start_ms as f64;
        start < restored && start + bar_ms(b) > return_at && moves::lead_voice(&b.intro_bars, start)
    }) {
        return None;
    }
    Some(ramp_ms)
}

/// A last word can be timed to its attack while the singer holds the
/// vowel for another bar. Follow a continuous lead into a clear rest.
/// A later backing vocal or an instrumental leaking into the voice
/// channel all the way through the outro is not a release.
fn held_word(a: &TrackAnalysis) -> Option<i64> {
    const STEP: i64 = crate::types::Edge::LEVEL_MS;
    let last = a.vocals.last()?.end_ms;
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    if last != a.vocal_end_ms || last < start + STEP || a.lufs <= -60.0 {
        return None;
    }
    let i = ((last - start) / STEP) as usize - 1;
    let note = voice.get(i..)?;
    let n = note.iter().take_while(|&&v| -0.5 * f32::from(v) >= a.lufs - 12.0).count();
    let end = start + (i + n) as i64 * STEP;
    let rest = note.get(n..n + 2)?;
    (end - last >= 3 * STEP && (end - last) as f64 <= 1.5 * bar_ms(a) && end <= a.silence_end_ms + STEP
        && rest.iter().all(|&v| -0.5 * f32::from(v) < a.lufs - 13.0)).then_some(end.min(a.silence_end_ms))
}

/// Reserve a little room for the line after a matched drum exit. The
/// outgoing tempo glide plays alone and costs no overlap. Do this before
/// the pitch check so a longer tail cannot put a retune under a word.
fn finish_line(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if p.out_loop.is_some() || a.vocal_end_ms <= p.out_start_ms || (a.stop_ms > 0 && a.vocals.is_empty() && !sung_ending(a)) {
        return;
    }
    let mut limit = room.slows.unwrap_or(room.out_dur as f64).min(a.silence_end_ms as f64);
    if a.gap_ms > p.out_start_ms {
        limit = limit.min(a.gap_ms as f64);
    }
    let until = |last: i64| {
        let release = ((last + MIN_FADE_MS) as f64).min(limit);
        let end = p.wall_of_out_heard(release - p.out_start_ms as f64).round() as i64;
        end.min(p.in_delay_ms + room.max_len)
    };
    // Short releases can be protected with the faders. Moving a
    // phrase for less than half a bar can break the incoming pickup.
    let held = held_word(a).filter(|&t| (t - a.vocal_end_ms) as f64 >= 0.5 * bar_ms(a));
    let to = held.map(until).filter(|&t| {
        t - p.out_fade_end_ms <= 2 * bar_ms(a) as i64 && !sings_before(b, p.in_start_ms as f64 + p.in_song_ms(t as f64))
    }).unwrap_or_else(|| until(vocal_release(a)));
    if to > p.out_fade_end_ms && to - p.out_fade_end_ms <= 2 * bar_ms(a) as i64
        && (b.vocals.is_empty() || !sings_before(b, p.in_start_ms as f64 + p.in_song_ms(to as f64)))
    {
        p.lengthen(to);
        p.out_fade_end_ms = to;
    }
}

/// A sine-squared fade is already 17 dB down a quarter of the way
/// from its quiet end. Keep the line in the loud part of the curve,
/// using the finished deck clocks without moving the bass exchange.
fn voice_faders(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    let end = p.out_fade_end_ms;
    let last = p.wall_of_out_heard((vocal_release(a) - p.out_start_ms) as f64).round() as i64;
    let first = if b.vocal_end_ms > 0 {
        let pickup = (b.vocal_start_ms - p.in_start_ms) as f64;
        (p.wall_of_in_song(pickup).round() as i64).max(p.in_delay_ms)
    } else {
        p.duration_ms
    };

    // At the file boundary the short blend has already stretched the crossing to
    // catch the final note. A rough release there must not turn its long
    // equal-power crossing into two open decks and a last-instant cut.
    let full_crossing = s.style == MixStyle::ShortBlend && (p.reverb.is_some() || p.in_low_pass.is_some())
        && a.duration_ms > 0 && p.out_start_ms + end >= a.duration_ms - 1;
    let measured = !a.vocals.is_empty() || (!full_crossing && !a.outro_bars.is_empty() && (a.stop_ms <= 0 || sung_ending(a)));
    if measured && last > 0 && last <= end + MIN_FADE_MS && (last <= first || (p.kind.beat_matched() && b.vocals.is_empty())) {
        // Keep at least two thirds of the fade after the word. At a
        // sung stop allow for the voice ringing past the last hit.
        let stop = a.stop_ms > 0 && (a.stop_ms - a.vocal_end_ms).abs() <= MIN_FADE_MS && end - last <= 2 * MIN_FADE_MS;
        let hold = if stop { end - MIN_FADE_MS } else { (last - (end - last) / 2).min(end - MIN_FADE_MS) };
        if hold > p.out_fade_start_ms {
            p.out_fade_start_ms = hold;
            // Where both faders now stay up, give the singer space
            // in the incoming midrange while its drums keep playing.
            let beat = (bar_ms(a) / bar_beats(a) as f64).round() as i64;
            if s.filter_effects && p.vocal_duck.is_none() && first >= last && hold - p.in_fade_end_ms >= beat {
                p.vocal_duck = Some(VocalDuck { until_ms: hold, release_ms: beat.min(hold), db: -6.0, hz: VOCAL_DUCK_HZ });
            }
            if let Some(lp) = &mut p.low_pass {
                lp.start_ms = lp.start_ms.max(hold);
                lp.end_ms = lp.end_ms.max(end);
            }
            // Leave room for the incoming kick without filtering the
            // entire voice out of the departing record.
            if let Some(hp) = p.high_pass.as_mut().filter(|hp| hp.start_ms < hold) {
                hp.to_hz = hp.to_hz.min(300.0);
            }
        }
    }

    let from = p.in_heard_ms();
    if first < last || first < from || first >= p.duration_ms || (b.vocals.is_empty() && b.intro_bars.is_empty()) {
        return;
    }
    // Under a song at full level a DJ's next one comes up over bars all the same: at its first word at once, it pops in.
    let slow = if s.style == MixStyle::Dj && p.kind.beat_matched() { (from + (DJ_RISE_LEAST * bar_ms(a)) as i64).min(p.out_fade_start_ms) } else { 0 };
    let up = first.max(from + MIN_FADE_MS).max(slow);
    p.in_fade_end_ms = p.in_fade_end_ms.min(up);
    if let Some(hp) = p.in_high_pass.as_mut().filter(|hp| hp.end_ms > up) {
        hp.start_ms = hp.start_ms.min((from + up) / 2);
        hp.end_ms = up;
    }
    if let Some(duck) = &mut p.vocal_duck {
        duck.until_ms = duck.until_ms.min(first);
        duck.release_ms = duck.release_ms.min(duck.until_ms);
    }
}

/// Two songs matched on the beat.
#[derive(Clone)]
struct Matched {
    /// Its window's score ([`worth`]).
    worth: f64,
    /// How long both may sing in it ([`shared_s`]).
    shared_s: f64,
    /// How much of the last word may be let go in it, seconds.
    cut_s: f64,
    /// The next song's drop, or where it fills out or starts to sing, lands on the swap.
    lands: bool,
    /// Only the wider tempo split needs an instrumental run-up.
    needs_intro: bool,
    /// How long the two are on one beat, bars and ms of the outgoing song.
    bars: f64,
    ms: f64,
    plan: TransitionPlan,
    /// The best window beside it that lets the old singer finish, where this one takes them away ([`last_line`]).
    waits: Option<Box<Matched>>,
    /// The windows beside it that are other arrangements ([`second`]).
    second: Vec<Matched>,
    /// A grid winner or its best different window, before the final corrections.
    shortlisted: bool,
    /// How much of its score is what the ear charged it. None where it was not heard.
    ear: Option<f64>,
}

impl Matched {
    fn found(&self, loose: bool) -> Found {
        Found { loose, worth: self.worth, lands: self.lands, ear: self.ear }
    }

    /// Over before it is heard as a mix, and nothing lands in it.
    fn short(&self) -> bool {
        !self.lands && (self.bars < SHORT_BARS || self.ms < SHORT_MS)
    }

    /// What a listener would miss in it, so that a move without the beat may be better.
    fn fault(&self, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> Option<String> {
        let p = &self.plan;
        let cut = (sung_cut_s(p, a, s.style) - self.cut_s).max(0.0);
        let overlap = (both_sing_s(p, a, b, s) - self.shared_s).max(0.0);
        let sunk = bridge::sag(p, a, b).unwrap_or(0.0);
        if cut > 0.0 {
            Some(format!("beat match loses {cut:.1} s of singing"))
        } else if overlap > 0.0 {
            Some(format!("beat match overlaps {overlap:.1} s of lead vocals"))
        } else if sunk > SAG_MOST {
            Some(format!("beat match sinks {sunk:.0} dB s under the songs"))
        } else {
            (s.style != MixStyle::Dj && !b.vocals.is_empty() && p.in_start_ms > b.vocal_start_ms).then(|| "beat match skips the first word".into())
        }
    }

    /// The window can appear to lose a line that the final plan leaves at
    /// a measured rest. Check that plan with both faders and both voices.
    fn playable(mut self, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<Self> {
        let fault = self.fault(a, b, s).is_some();
        if fault && !s.part_singers {
            return None;
        }
        self.plan = self.finished(a, b, room, s);
        if bridge::loses_both_leads(&self.plan, b) { return None; }
        if fault && (self.plan.out_unsung_from_ms.is_none() || self.fault(a, b, s).is_some()) {
            return None;
        }
        Some(self)
    }

    fn finished(&self, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> TransitionPlan {
        let mut p = self.plan.clone();
        let (a, b) = in_one_metre(a, b, room.loose);
        let (beats, ear) = (warp::Kept::of(&a, &b), ear::Ear::of(&a, &b));
        finish_matched(&mut p, &a, &b, room, s, Known { beats: &beats, ear: ear.as_ref() });
        p
    }
}

/// Both songs as the last steps of a mix need them, worked out once for every window that is tried.
#[derive(Clone, Copy)]
struct Known<'x> {
    beats: &'x warp::Kept,
    ear: Option<&'x ear::Ear>,
}

/// How far into the old song its beats are known to be the ones `p` is locked to, ms: past a grid laid over them where it
/// follows them one by one, and on over bars without a beat.
fn beats_hold(p: &TransitionPlan, a: &TrackAnalysis, beats: &warp::Kept) -> i64 {
    let bar = bar_ms(a) as i64;
    let follows = !p.in_rates.is_empty() || !p.out_rates.is_empty();
    let grid = if a.outro_grid_to_ms > 0 && !follows { a.outro_grid_to_ms } else { i64::MAX };
    let kept = beats.out.last().map_or(i64::MAX, |x| x.at_ms + bar).min(grid);
    if moves::drums_end(a).is_some_and(|t| t <= kept) {
        return a.silence_end_ms;
    }
    let after = a.outro_bars.iter().position(|x| x.start_ms > kept).map_or(&[][..], |i| &a.outro_bars[i..]);
    after.iter().take_while(|x| moves::beatless(x)).last().map_or(kept, |x| x.start_ms + bar)
}

/// When the outro reaches a point in the recording, in ms from the start
/// of the mix. Round the grid and the fade alike. Otherwise a fraction
/// of a millisecond after a glide can turn bars of a fade into a quiet tail.
fn outro_in_mix(p: &TransitionPlan, song_ms: f64) -> i64 {
    p.wall_of_out_heard(song_ms - p.out_start_ms as f64).round() as i64
}

/// Where the old song starts to slow down, ms into `p`.
fn slows_at(p: &TransitionPlan, room: Room) -> i64 {
    room.slows.map_or(i64::MAX, |t| outro_in_mix(p, t))
}

/// An old song that still plays goes down over bars after its bass has gone, and not with it: the mix is made longer by
/// what that takes, as far as its music, its beats and the longest mix allow.
fn let_go_slowly(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, beats: &warp::Kept) {
    let Some(swap) = p.bass_swap.filter(|_| p.out_tail.is_none() && p.roll.is_none() && p.brake.is_none() && p.out_loop.is_none()) else { return };
    let gone = swap.at_ms + swap.len_ms;
    let bar = bar_ms(a);
    let most = outro_in_mix(p, beats_hold(p, a, beats).min(a.silence_end_ms) as f64);
    let end = (gone + (LET_GO_BARS.1 * bar) as i64).min(most).min(room.max_len + p.in_delay_ms).min(slows_at(p, room));
    if end - p.out_fade_end_ms < (0.5 * bar) as i64 || !bridge::plays_on(p, a, end) {
        return;
    }
    // Not into its next line, which would be left halfway.
    let song = |t: i64| p.out_start_ms as f64 + p.out_heard_ms(t as f64);
    if sings_after(a, song(p.out_fade_end_ms)) && a.outro_bars.iter().any(|x| x.voice >= SOONER_VOICE && (song(p.out_fade_end_ms)..song(end)).contains(&(x.start_ms as f64))) {
        return;
    }
    let mut longer = p.clone();
    longer.lengthen(end);
    longer.out_fade_start_ms = longer.out_fade_start_ms.max(gone).min(end - (DJ_FALL_BARS * bar) as i64).max(p.out_fade_start_ms);
    longer.out_fade_end_ms = end;
    // The beats together until here part where the song is let run on.
    let swapped = (swap.at_ms + swap.len_ms) as f64;
    if warp::check(&longer, beats, swapped).is_err() && warp::check(p, beats, swapped).is_ok() {
        return;
    }
    if longer.in_key.is_none_or(|k| key_returns(&longer, f64::from(k.semitones), b, room.in_dur, s.style).is_some()) {
        *p = longer;
    }
}

/// A song that sings to its last bar stays up to the last word, and is gone with it at full level: once the next one has
/// the bass it comes down over its last bars instead, every word still heard. All the way down where its singer is gone.
fn ease_out(p: &mut TransitionPlan, a: &TrackAnalysis) {
    let Some(swap) = p.bass_swap.filter(|_| p.out_tail.is_none() && p.roll.is_none() && p.brake.is_none()) else { return };
    let bars = |n: f64| (n * bar_ms(a)) as i64;
    let gone = swap.at_ms + swap.len_ms;
    // Let the last fill resolve. Holding an undrummed coda at full level
    // through the next phrase masks the new band's accents.
    if p.out_fade_end_ms > gone + bars(5.0) && moves::drums_end(a).is_some_and(|t| {
        (p.wall_of_out_heard((t - p.out_start_ms) as f64) - gone as f64).abs() <= bar_ms(a)
    }) {
        p.out_fade_start_ms = p.out_fade_start_ms.min(gone + bars(1.0));
        p.out_fade_end_ms = gone + bars(5.0);
        if let Some(lp) = &mut p.low_pass {
            lp.end_ms = lp.end_ms.min(p.out_fade_end_ms).max(lp.start_ms);
        }
    }
    let end = p.out_fade_end_ms;
    let from = gone.max(end - bars(DJ_FALL_BARS)).max(p.in_heard_ms());
    // Where it has a bar or two left after its last word it goes down over those.
    if end - from < bars(LET_GO_BARS.0) || end - p.out_fade_start_ms >= bars(LET_GO_BARS.0) {
        return;
    }
    let unsung = p.out_unsung_from_ms.is_some_and(|ms| p.out_start_ms as f64 + p.out_heard_ms(from as f64) >= ms as f64);
    p.out_fade_start_ms = from;
    if !unsung {
        p.out_tail = Some(Tail { db: LAST_WORDS_DB, end_ms: end });
        p.out_fade_end_ms = end - MIN_FADE_MS;
    }
}

/// The best mix on the beat over the other stretches of either end ([`other_grids`]), finished, when it is better than
/// the one over the grids in use and nothing would be missed in it.
fn other_stretches((a, mut passed): (&TrackAnalysis, Option<&mut second::Passed<'_>>), (b, incs): (&TrackAnalysis, &[TrackAnalysis]), room: Room, s: &AutoMixSettings, short_cause: &str, by_beats: bool, whole: (&TrackAnalysis, &TrackAnalysis)) -> Option<Matched> {
    let outs = other_grids(a, true, room.loose);
    // The short blend tries the original grids separately. The loose DJ pass
    // includes them here, even when there are no other stretches.
    if !room.loose && outs.is_empty() && incs.is_empty() {
        return None;
    }
    let mut best: Option<Matched> = None;
    for (i, x) in core::iter::once(a).chain(&outs).enumerate() {
        for (j, y) in core::iter::once(b).chain(incs).enumerate() {
            if !grid_ok(x) || !grid_ok(y) {
                continue;
            }
            let over = best.as_ref().map(|b| b.worth).into_iter().chain(room.over).reduce(f64::max);
            let Ok(mut m) = matched_pair((x, y), Room { over, ..room }, s, short_cause, by_beats || i + j > 0, whole, passed.as_mut().is_some_and(|p| p.search())) else { continue };
            let (line, second) = (m.waits.take(), std::mem::take(&mut m.second));
            if let Some(passed) = &mut passed {
                let finish = |mut m: Matched| {
                    m = m.playable(x, y, room, s)?;
                    if i + j > 0 { m.worth -= outside_grid_cost(&m.plan, (x, y), (a, b), drift_limit(s)); }
                    Some(m)
                };
                // A shortened copy has forgotten what is sung past its exit.
                if let Some(line) = line.filter(|_| room.line.is_none()) { passed.waits.loose(*line, finish); }
                for m in second.into_iter().filter_map(finish) { passed.other(true, m); }
            }
            if best.as_ref().is_some_and(|b| b.worth >= m.worth) {
                continue;
            }
            if let Some(mut m) = m.playable(x, y, room, s) {
                if s.style == MixStyle::Dj && i + j > 0 {
                    m.worth -= outside_grid_cost(&m.plan, (x, y), (a, b), drift_limit(s));
                    if over.is_some_and(|score| score >= m.worth) {
                        continue;
                    }
                }
                let before = best.replace(m);
                if let Some((passed, m)) = passed.as_mut().zip(before) {
                    if room.line.is_none() { passed.beaten(true, m); } else { passed.other(true, m); }
                }
            }
        }
    }
    best
}

/// A short stretch can lock perfectly while the rest of the mix plays on two beats.
/// Check the same marks playback uses. The window has paid for its own loose beats
/// already. Allow one more brief disagreement where the tracker changed grids.
fn outside_grid_cost(p: &TransitionPlan, stretch: (&TrackAnalysis, &TrackAnalysis), whole: (&TrackAnalysis, &TrackAnalysis), max_change: f64) -> f64 {
    let apart = |a: &TrackAnalysis, b: &TrackAnalysis| {
        let mut mix = p.clone();
        warp::settle(&mut mix, a, b, max_change);
        warp::apart_s(&mix, a, b)
    };
    let (a, b) = in_one_metre(whole.0, whole.1, p.kind == TransitionKind::BeatMatched);
    let heard = apart(&a, &b);
    if heard <= 2.0 * APART_FREE_S {
        return 0.0;
    }
    let paid = apart(stretch.0, stretch.1).max(APART_FREE_S);
    APART_COST * (heard - paid - APART_FREE_S).max(0.0)
}

/// Whether a DJ cues the incoming song in at `t` (ms), past [`MAX_SKIP_MS`] of it: what goes unheard is the quiet opening
/// of a song made for it, on a machine's beat or with a drop to come (a guitar that opens a ballad is the song),
/// with a sample or two of a voice at most, and not more than [`CUED_PAST_MS`] or a quarter of the song.
fn cues_past(b: &TrackAnalysis, t: f64) -> bool {
    let (unheard, heard) = b.intro_bars.split_at(b.intro_bars.partition_point(|x| (x.start_ms as f64) < t));
    let mean = |bars: &[crate::types::BarProfile], of: fn(&crate::types::BarProfile) -> f32| bars.iter().map(of).sum::<f32>() / bars.len().max(1) as f32;
    let quiet = mean(unheard, |x| x.level_db);
    let skips = t - b.silence_start_ms as f64;
    (skips <= MAX_SKIP_MS as f64 || b.drop_ms as f64 >= t || b.stability >= MACHINE_STABILITY) && skips <= CUED_PAST_MS.min((music_end(b, b.duration_ms) - b.silence_start_ms) as f64 / 4.0) && !unheard.is_empty() && !heard.is_empty()
        && mean(unheard, |x| x.voice) <= CUED_PAST_SUNG && quiet <= -QUIET_OPENING_DB && quiet <= mean(heard, |x| x.level_db) - QUIET_OPENING_DB
}

/// The most of a quiet opening a DJ cues past, and how far under the song it is.
pub(crate) const CUED_PAST_MS: f64 = 62_000.0;
const CUED_PAST_SUNG: f32 = 0.2;
/// The steadiness of a whole song only machines keep.
const MACHINE_STABILITY: f32 = 0.9;
const QUIET_OPENING_DB: f32 = 3.0;

/// The mean level of the [`FULL_BARS`] bars from `t`, dB against the song's; None where they are not all profiled.
fn level_from(bars: &[crate::types::BarProfile], t: f64, bar: f64) -> Option<f32> {
    let sum = (0..FULL_BARS).map(|i| moves::bar_at(bars, t + (i as f64 + 0.5) * bar).map(|x| x.level_db)).sum::<Option<f32>>()?;
    Some(sum / FULL_BARS as f32)
}

/// How far the next song is under the last one once that has left, dB past what is free.
fn lands_under(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let (bar, bar_in) = (bar_ms(a), bar_ms(b));
    let before = level_from(&a.outro_bars, p.out_start_ms as f64 - FULL_BARS as f64 * bar, bar);
    let after = level_from(&b.intro_bars, p.in_start_ms as f64 + p.in_song_ms(p.out_fade_end_ms.min(p.duration_ms) as f64), bar_in);
    before.zip(after).map_or(0.0, |(before, after)| f64::from(before.min(0.0) - after - ENERGY_FREE_DB).clamp(0.0, 12.0))
}

/// Per dB of [`lands_under`] for a move that shares no tempo.
const SINKS_COST: f64 = 0.16;

/// Where the opening rises to the song's own level and stays there for bars, ms.
fn fills_out(b: &TrackAnalysis) -> Option<f64> {
    let bars = &b.intro_bars;
    let mean = |r: std::ops::Range<usize>| bars.get(r).map(|x| x.iter().map(|b| b.level_db).sum::<f32>() / x.len().max(1) as f32);
    (2..bars.len()).find(|&i| {
        mean(i..i + FULL_BARS).zip(mean(i.saturating_sub(8)..i)).is_some_and(|(after, before)| after >= -ENERGY_FREE_DB && bars[i].level_db >= -ENERGY_FREE_DB && after - before >= FULL_RISE_DB)
    }).map(|i| bars[i].start_ms as f64)
}

/// Bars a level is taken over, and how far under the song's own is still full.
const FULL_BARS: usize = 4;
const ENERGY_FREE_DB: f32 = 2.0;
/// The rise over the eight bars before that tells filling out from a song already full.
const FULL_RISE_DB: f32 = 2.5;

/// How long both songs may sing at once, seconds. A DJ lays a short opening under the last line for its drop to land
/// on the bar after it, and the EQ keeps the voices apart. Not over words whose times are known.
fn shared_s(landing: Landing, a: &TrackAnalysis, b: &TrackAnalysis, prof: &Profile) -> f64 {
    if prof.lands_on_voice && a.vocals.is_empty() && b.vocals.is_empty() && matches!(landing, Landing::Drop | Landing::IntroEnd) { 2.0 } else { 0.0 }
}

/// A song counted in three as one counted in four: two of its bars are one of these, their six beats heard against four.
/// The bars of the two songs then start together, which is what is heard. None without its beats.
fn in_fours(x: &TrackAnalysis, outro: bool) -> Option<TrackAnalysis> {
    let (beats, bars) = if outro { (&x.outro_beats, &x.outro_bars) } else { (&x.intro_beats, &x.intro_bars) };
    let beats = super::curve::cleaned(beats);
    // Of its bars every other starts one: those its phrases start on.
    let phrases: Vec<i64> = phrase::starts(bars, !outro).into_iter().map(|i| bars[i].start_ms).collect();
    let from = beats.iter().position(|b| b.downbeat)?;
    let starts = |from: usize| beats[from..].iter().step_by(6).filter(|b| phrases.iter().any(|t| (t - b.at_ms).abs() <= FOURS_NEAR_MS)).count();
    let from = if beats.len() > from + 3 && starts(from + 3) > starts(from) { from + 3 } else { from };
    let four: Vec<crate::types::Beat> = (0..).map(|k| (k, from + 3 * k / 2)).take_while(|&(_, i)| i + 1 < beats.len()).map(|(k, i)| {
        let (x, y) = (beats[i], beats[i + 1]);
        if k % 2 == 0 { crate::types::Beat { downbeat: k % 4 == 0, ..x } } else { crate::types::Beat { at_ms: (x.at_ms + y.at_ms) / 2, downbeat: false, sure: x.sure && y.sure } }
    }).collect();
    let grid = TrackAnalysis { bpm: x.bpm * 4.0 / 6.0, beats_per_bar: 4, beat_offset_ms: four.first()?.at_ms as f64, downbeat_phase: 0, ..x.clone() };
    Some(if outro { TrackAnalysis { outro_beats: four, ..grid } } else { TrackAnalysis { intro_beats: four, ..grid } })
}

/// How far a phrase of it starts from a beat it starts on, ms.
const FOURS_NEAR_MS: i64 = 150;

/// Both songs in bars of four where only one of them was counted so, as they are mixed: two bars of two make one of four, and
/// a tracker unsure of a bar often hears two. The backbeats meet either way. Bars of three only in a `loose` mix.
fn in_one_metre<'x>(a: &'x TrackAnalysis, b: &'x TrackAnalysis, loose: bool) -> (Cow<'x, TrackAnalysis>, Cow<'x, TrackAnalysis>) {
    let counted = |x: &'x TrackAnalysis, other: &TrackAnalysis, outro: bool| {
        let fours = match (bar_beats(x), bar_beats(other)) {
            (2, 4) => Some(TrackAnalysis { beats_per_bar: 4, ..x.clone() }),
            (3, 4) if loose => in_fours(x, outro),
            _ => None,
        };
        fours.map_or(Cow::Borrowed(x), Cow::Owned)
    };
    (counted(a, b, true), counted(b, a, false))
}

fn matched_pair((a, b): (&TrackAnalysis, &TrackAnalysis), room: Room, s: &AutoMixSettings, short_cause: &str, by_beats: bool, whole: (&TrackAnalysis, &TrackAnalysis), collect: bool) -> Result<Matched, String> {
    let (a, b) = in_one_metre(a, b, room.loose);
    let (a, b) = (&*a, &*b);
    let laid = |m: &mut Matched| {
        let p = &mut m.plan;
        if s.filter_effects && bridge::spent_lock(p, a, b) {
            return Err("the ending has faded below the incoming beat".to_string());
        }
        end_lines(p, a, b, room, s);
        if m.needs_intro && !room_to_accelerate(m.finished(a, b, room, s), whole.0, whole.1, drift_limit(s)) {
            return Err("not enough steady instrumental bars for the tempo change".into());
        }
        Ok(())
    };
    let matched = |song: &TrackAnalysis, cause: &str| {
        let mut m = beat_matched(a, song, room, s, cause, by_beats, collect)?;
        m.waits = m.waits.take().and_then(|mut w| laid(&mut w).ok().map(|()| w));
        m.second.retain_mut(|w| laid(w).is_ok());
        laid(&mut m).map(|()| m)
    };
    if let Some(st) = key_shift(a, b).filter(|_| s.keep_pitch) {
        let keyed = transposed(b, st);
        let v = pair_gate(a, &keyed, room.out_dur);
        match matched(&keyed, if v.clash { v.cause } else { v.short_cause }) {
            Ok(mut m) => {
                let keyed = |p: &mut TransitionPlan| (s.style != MixStyle::Dj || !spoils_chord(p, a, b, st)) && in_key(p, st, b, room.in_dur, s.style);
                if keyed(&mut m.plan) {
                    m.waits = m.waits.take().and_then(|mut w| keyed(&mut w.plan).then_some(w));
                    m.second.retain_mut(|w| keyed(&mut w.plan));
                    return Ok(m);
                }
            }
            Err(e) if e == BEHIND => return Err(e),
            Err(_) => {}
        }
    }
    matched(b, short_cause)
}

/// Camelot distance when both keys are trusted; where one is not, [`KEY_FAR`] for two ends whose notes rub, and None for
/// no reason to keep them apart.
pub(super) fn camelot_dist(a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i32> {
    if a.key_confidence >= KEY_MIN_CONFIDENCE && b.key_confidence >= KEY_MIN_CONFIDENCE {
        return key_distance(a.key, b.key);
    }
    (harmony_fit(&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony)? < NOTES_RUB).then_some(KEY_FAR)
}

/// [`harmony_fit`] below which two songs are as good as in keys far apart.
const NOTES_RUB: f64 = -0.05;

/// A fade's filter: a soft low-pass on the outgoing song over the second half only where confident keys clash, so its
/// chords give way. No sweep down to a muffle: that "underwater" fade is what Apple dropped in iOS 27.
fn apply_fade_filter(p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings, dur: i64) {
    if !s.filter_effects || dur < 2000 {
        return;
    }
    if a.zip(b).is_some_and(|(a, b)| camelot_dist(a, b).is_some_and(|d| d >= KEY_CLASH)) {
        p.low_pass = Some(low_pass(dur / 2, dur, SWEEP_TO_HZ_SOFT));
    }
}

/// Confident keys this far apart on the Camelot wheel clash under a fade.
const KEY_CLASH: i32 = 3;

pub fn plan(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> TransitionPlan {
    plan_telling(out, inc, out_duration_ms, in_duration_ms, s, None)
}

/// Keep the same final clock for playback, the queue grade and the
/// separate performance check. Searching again can change the whole mix.
fn planned(
    out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings, search: Search, told: Option<&mut Offers>,
) -> search::Selection {
    let mut selection = search::planned(out, inc, out_ms, in_ms, s, search, told);
    if let Some((a, b)) = out.zip(inc).filter(|_| s.style == MixStyle::Dj) {
        let p = &mut selection.plan;
        if p.kind == TransitionKind::ReverbWash && p.reverb.is_none() {
            hold_switch_line(p, a, b, s);
        } else {
            finish_wash(p, a, b, out_ms, s);
        }
    }
    selection
}

/// A short wash can be pinned to the queue's whole second because the
/// final hit would fall outside it. Move only that finished mix, and only
/// where both truncating and rounding the measured length give that second.
fn finish_wash(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, stated: i64, s: &AutoMixSettings) {
    use crate::types::{BandMove, Edge, Window};
    let missing = a.duration_ms.saturating_sub(stated);
    if p.kind != TransitionKind::ReverbWash || stated <= 0 || stated % 1_000 != 0 || !(1..500).contains(&missing)
        || p.out_start_ms + p.out_fade_end_ms != stated || p.out_fade_end_ms - p.out_fade_start_ms >= MIN_FADE_MS
        || p.reverb.is_none_or(|r| r.send.end_ms != p.out_fade_end_ms || r.freeze_ms != 0 || r.fill_break)
        || p.tempo_ratio != 1.0 || p.bend.is_some() || p.out_glide.is_some() || !p.out_rates.is_empty() || !p.in_rates.is_empty()
        || p.out_loop.is_some() || p.in_loop.is_some() || p.roll.is_some() || p.brake.is_some() || p.out_tail.is_some()
        || p.out_unsung_from_ms.is_some() || p.echo.is_some() {
        return;
    }
    // A switch clamped to EOF leaves just the click guard after the landing.
    let landing = p.out_fade_end_ms - DECLICK_MS as i64;
    if p.in_delay_ms != landing && p.in_fade_end_ms != landing && !p.bass_swap.is_some_and(|s| s.at_ms + s.len_ms == landing) {
        return;
    }
    // A cold stop in the last measured block, with sound right to EOF.
    // Leave the timing alone if the overlap has a beat or a line to hit.
    if a.silence_end_ms != a.duration_ms || a.stop_ms <= stated || !(0..Edge::LEVEL_MS).contains(&(a.duration_ms - a.stop_ms))
        || a.exit_ms != 0 || a.gap_ms != 0 || a.last_drop_ms >= p.out_start_ms || a.vocal_end_ms > p.out_start_ms
        || a.vocals.iter().any(|v| v.end_ms > p.out_start_ms) || a.outro_grid_to_ms > p.out_start_ms
        || a.outro_beats.iter().any(|b| b.sure && b.at_ms >= p.out_start_ms)
        || !(-55.0..0.0).contains(&a.lufs) {
        return;
    }
    let blocks = (missing as usize).div_ceil(Edge::LEVEL_MS as usize);
    let Some(tail) = a.tail.as_ref().filter(|t| t.levels.len() == Edge::LEVELS) else { return };
    if tail.levels.iter().rev().take(blocks).all(|&x| -0.5 * f32::from(x) >= a.lufs - SINKS_DB) {
        p.out_start_ms += missing;
        // The glide to a louder song raises the old deck. If the restored
        // tail sings over the new line, yield the mids but keep the hit.
        let (start_ms, end_ms) = (p.in_fade_end_ms, p.out_fade_start_ms);
        if s.filter_effects && p.in_gain_db < 0.0 && p.out_eq.is_none() && p.mid_dip.is_none()
            && p.out_start_ms + end_ms >= stated && start_ms + Edge::LEVEL_MS <= end_ms
            && sings_before(b, p.in_start_ms as f64 + p.in_sample_ms(end_ms as f64))
            && moves::both_lead(p, a, b, end_ms as f64) {
            let mid = BandMove { window: Window { start_ms, end_ms }, db: MIDS_DOWN_DB };
            p.out_eq = Some(DeckEq { mid: Some(mid), ..Default::default() });
        }
    }
}

/// A switch that keeps the only line by the fader alone can still
/// lose it to the glide towards a quieter song. Hold through that
/// line over a measured instrumental entrance and keep the glide
/// above half gain. Leave the cue and bass exchange in place.
fn hold_switch_line(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    use second::Passage;
    let last = a.vocal_end_ms - p.out_start_ms;
    if p.in_gain_db <= 0.0 || p.fader_ride.is_some() || p.out_unsung_from_ms.is_some()
        || p.tempo_ratio != 1.0 || p.out_loop.is_some() || p.in_loop.is_some() || p.bend.is_some()
        || p.out_glide.is_some() || !p.out_rates.is_empty() || !p.in_rates.is_empty()
        || a.vocal_start_ms < p.out_start_ms + p.out_fade_start_ms || a.vocal_start_ms >= a.vocal_end_ms
        || last + MIN_FADE_MS > p.out_fade_end_ms || p.in_fade_end_ms > p.out_fade_start_ms
        || super::mixer::deck_gains(p)(last as f64).0 >= 0.5 {
        return;
    }
    let to = p.in_start_ms as f64 + p.in_sample_ms(p.out_fade_end_ms as f64);
    if sings_before(b, to) || moves::first_lead(b).is_some_and(|t| (t as f64) < to) { return; }
    let Some(before) = Passage::of(p, a, b, s) else { return };
    let mut held = p.clone();
    held.out_fade_start_ms = last;
    held.in_gain_db = held.in_gain_db.min(6.0);
    if Passage::of(&held, a, b, s).is_some_and(|after| before.veto(&after).is_none()) {
        *p = held;
    }
}

/// [`plan`], telling what it was chosen from.
pub fn plan_telling(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings, told: Option<&mut Offers>) -> TransitionPlan {
    let mut told = told;
    let mut p = planned(out, inc, out_duration_ms, in_duration_ms, s, Search::Playback, told.as_deref_mut()).plan;
    if let Some((a, b)) = out.zip(inc).filter(|_| s.style == MixStyle::Dj) {
        last_line::let_phrase_end(&mut p, a, b, Room::new(out, inc, out_duration_ms, in_duration_ms, s));
        if let Some(chosen) = told.and_then(|t| t.list.iter_mut().find(|o| o.chosen)) {
            chosen.out_start_ms = p.out_start_ms;
            chosen.duration_ms = p.duration_ms;
        }
        loop_before_voice(&mut p, b);
    }
    describe_voices(&mut p, out.zip(inc));
    p
}

/// The window requests a filter. Later moves can drop it, and even a
/// requested vocal removal can arrive late and become just a band cut.
/// Report overlapping leads on the final clocks, never promise separation.
fn describe_voices(p: &mut TransitionPlan, songs: Option<(&TrackAnalysis, &TrackAnalysis)>) {
    let Some(at) = p.reason.find(OVERLAP_NOTE) else { return };
    let end = at + OVERLAP_NOTE.len();
    // A shortened window can already name the same cause.
    if p.reason[..at].contains(VOCALS_OVERLAP) || p.reason[end..].contains(VOCALS_OVERLAP)
        || !songs.is_some_and(|(a, b)| moves::lead_overlap(p, a, b) > CLASH_LEAST_S) {
        p.reason.replace_range(at..end, "");
    }
}

/// The player crossfades this much of the music after the slice at each wrap (engine::SEAM_MS).
const LOOP_SEAM_MS: i64 = 30;
const LOCK_MS: f64 = 20.0;

/// Keep the chosen landing and faders. A planned voice removal can arrive late, leaving the pickup audible.
/// If the two halves play the same beat, repeat the first half twice instead of clipping the word.
fn loop_before_voice(p: &mut TransitionPlan, b: &TrackAnalysis) {
    let Some(l) = p.in_loop.filter(|l| (1..=MAX_IN_REPEATS).contains(&i64::from(l.repeats))) else { return };
    if b.vocal_end_ms <= b.vocal_start_ms || p.out_loop.is_some() || !p.in_rates.is_empty() || p.bend.is_some() {
        return;
    }
    if l.repeats > 1 && (!(1_600..=16_000).contains(&l.ms) || !(0..=60_000).contains(&p.in_delay_ms)) { return; }
    let from = p.in_start_ms as f64;
    let cuts = |ms: i64| sings_before(b, from + p.in_played_ms((p.in_delay_ms.max(0) + ms + LOOP_SEAM_MS) as f64));
    // A slice with an odd number of milliseconds brings the landing forward by one millisecond.
    let half = l.ms / 2;
    if !cuts(l.ms) || cuts(half) { return; }
    let span = half as f64 * p.tempo_ratio;
    let bar = bar_ms(b);
    let bars = (span / bar).round() as usize;
    if !matches!(bars, 2 | 4) || (span / bar - bars as f64).abs() >= 0.1
        || !moves::unsung(b, &b.intro_bars, from, bars, bar) || !moves::seamless(&b.intro_bars, from, bars, bar) {
        return;
    }
    // Require a full grid on both halves. Replacing the second must not move its attacks off the beat.
    let count = bars * bar_beats(b) as usize;
    let start = b.intro_beats.partition_point(|x| (x.at_ms as f64) < from - LOCK_MS);
    let Some(beats) = b.intro_beats.get(start..start + 2 * count) else { return };
    let (first, second) = beats.split_at(count);
    if first.iter().zip(second).enumerate().any(|(i, (x, y))| {
        !x.sure || !y.sure || x.downbeat != y.downbeat
            || (x.at_ms as f64 - from - i as f64 * span / count as f64).abs() > LOCK_MS
            || (y.at_ms as f64 - x.at_ms as f64 - span).abs() > LOCK_MS
    }) {
        return;
    }
    if l.repeats > 1 {
        // Halving would exceed the repeat cap. Keep the four bars and
        // change only the half beat leading into each wrap.
        if bars != 2 || p.loop_pickup.is_some() || !can_borrow(p, l, b, start, bar) { return; }
        p.loop_pickup = Some(crate::types::LoopPickup { cue_ms: p.in_start_ms, slice_ms: l.ms, tempo_ratio: p.tempo_ratio });
        if !p.valid_pickup() {
            p.loop_pickup = None;
            return;
        }
        p.reason += ", borrowed the previous bar's last half beat at each wrap to keep the first word whole";
        return;
    }
    p.in_loop = Some(InLoop { ms: half, repeats: 2 });
    p.reason += &format!(", shortened to the first {bars} bars twice to keep the first word whole");
}

/// The donor must cover both the new splice and the fade into the next
/// pass. A missing chord estimate alone is no evidence of a match.
fn can_borrow(p: &TransitionPlan, l: InLoop, b: &TrackAnalysis, start: usize, bar: f64) -> bool {
    if !p.kind.beat_matched() || p.roll.is_some()
        || b.beats_per_bar != 4 || !matches!(b.intro_beats_per_bar, 0 | 4) {
        return false;
    }
    let from = p.in_start_ms as f64;
    let back = (l.ms + 2) / 4;
    let splice = l.ms - back / 8;
    let clear = from + (splice + 3 * LOOP_SEAM_MS) as f64 * p.tempo_ratio;
    if sings_before(b, clear) || b.duration_ms as f64 <= from + (l.ms + LOOP_SEAM_MS) as f64 * p.tempo_ratio
        || b.vocals.iter().any(|v| v.end_ms <= v.start_ms || v.start_ms as f64 <= clear && v.end_ms as f64 > from)
        || !moves::unsung(b, &b.intro_bars, from, 3, bar) || !moves::seamless(&b.intro_bars, from, 3, bar) {
        return false;
    }
    let Some(grid) = b.intro_beats.get(start..=start + 16) else { return false };
    let beat = l.ms as f64 * p.tempo_ratio / 16.0;
    if grid.iter().enumerate().any(|(i, x)| !x.sure || x.downbeat != (i % 4 == 0)
        || (x.at_ms as f64 - from - i as f64 * beat).abs() > LOCK_MS)
        || grid[12..].iter().zip(&grid[8..]).any(|(x, y)| (x.at_ms as f64 - y.at_ms as f64 - back as f64 * p.tempo_ratio).abs() > LOCK_MS) {
        return false;
    }
    let first = b.intro_bars.partition_point(|x| (x.start_ms as f64) < from - LOCK_MS);
    let Some(bars) = b.intro_bars.get(first..first + 4) else { return false };
    if bars.iter().enumerate().any(|(i, x)| (x.start_ms as f64 - from - i as f64 * bar).abs() > LOCK_MS
        || !(0.0..=1.0).contains(&x.voice) || !(0.0..=1.0).contains(&x.pulse)
        || i < 3 && !x.repeat1.is_some_and(|r| (moves::SEAM_MIN..=1.0).contains(&r))) {
        return false;
    }
    let (donor, last) = (&bars[2], &bars[3]);
    donor.voice == 0.0 && (donor.level_db - last.level_db).abs() <= 1.5 && (donor.low_db - last.low_db).abs() <= 1.5
        && donor.chord == last.chord && donor.chord <= 36 && (donor.pulse - last.pulse).abs() <= 0.1
        && (donor.chord != 0 || bars.iter().all(|x| x.pulse >= 0.9) && last.voice > 0.0 && last.voice <= 0.1)
}

/// A challenger selected for its instrumental texture needs a clear pickup.
/// Use the playback plan since the final cue may differ from the shortlist.
pub fn clear_pickup(a: &TrackAnalysis, b: &TrackAnalysis, out_ms: i64, in_ms: i64, s: &AutoMixSettings) -> bool {
    if b.vocal_end_ms <= b.vocal_start_ms { return true; }
    let p = plan(Some(a), Some(b), out_ms, in_ms, s);
    before_first_line(&p, b.vocal_start_ms)
}

fn before_first_line(p: &TransitionPlan, voice: i64) -> bool {
    // Allow four audible seconds of backing before the singer. Starting
    // the deck with its fader closed gives the listener no extra time.
    voice > p.in_start_ms && p.wall_of_in_song((voice - p.in_start_ms) as f64) >= p.in_heard_ms() as f64 + 4_000.0
}

/// One complete arrangement, including any late corrections to the
/// clocks and faders. A second phrase must pass the same checks.
fn arrange(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> (TransitionPlan, Option<Found>) {
    arrange_two(out, inc, out_duration_ms, in_duration_ms, s, None)
}

/// [`arrange`], with what the same search found `beside` its mix.
fn arrange_two(
    out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings,
    mut beside: Option<&mut Beside>,
) -> (TransitionPlan, Option<Found>) {
    let room = Room::new(out, inc, out_duration_ms, in_duration_ms, s);
    let mut matched = None;
    let p = made(out, inc, room, s, &mut matched, beside.as_deref_mut());
    if let Some(beside) = beside {
        let settle = |(p, found)| (settled(p, out, inc, out_duration_ms, in_duration_ms, s), found);
        beside.waits = beside.waits.take().map(settle);
        beside.others = beside.others.drain(..).map(|(short, m)| (short, settle(m))).filter(|(_, (p, _))| second::fits(p)).collect();
    }
    (settled(p, out, inc, out_duration_ms, in_duration_ms, s), matched)
}

/// The late corrections to the clocks and faders of a mix.
fn settled(mut p: TransitionPlan, out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> TransitionPlan {
    let room = Room::new(out, inc, out_duration_ms, in_duration_ms, s);
    if let Some((a, b)) = out.zip(inc).filter(|_| p.kind.beat_matched()) {
        let (four_a, four_b) = in_one_metre(a, b, p.kind == TransitionKind::BeatMatched);
        let max_change = drift_limit(s);
        warp::settle(&mut p, &four_a, &four_b, max_change);
        if s.style == MixStyle::Dj {
            if let Some(mut pickup) = s.filter_effects.then(|| {
                bridge::over_quiet_intro(&p, a, b, room).or_else(|| quiet::through_build(&p, a, b, room))
            }).flatten() {
                pickup.takeover_ms = bridge::takeover(&pickup, a, b);
                p = pickup;
            }
            in_tune(&mut p, a, b, in_duration_ms, s);
            if s.filter_effects {
                bridge::answer_rest(&mut p, b);
                bridge::trade_last_line(&mut p, a, b, room, max_change);
                bridge::clear_riser(&mut p, &four_a, &four_b, out_duration_ms, max_change);
                bridge::open_verse(&mut p, a, b, out_duration_ms);
                arrival::shape(&mut p, a, b, s.previous);
                audition::repair(&mut p, a, b, s.match_loudness);
            }
        }
    }
    if s.style == MixStyle::Dj && s.filter_effects && matches!(p.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade) {
        if let Some((a, b)) = out.zip(inc) {
            if let Some(next) = audition::finish_word(&p, a, b, room, s.match_loudness)
                .or_else(|| audition::check_switch(&p, a, b, room, s.match_loudness))
                .or_else(|| audition::catch_stop(&p, a, b, room, s.match_loudness)) {
                p = next;
            }
        }
    }
    p
}

/// The next song tuned to the old one while they play together, on top of any change of key: bands tune by ear, and two
/// of them 30 cents apart are sour at the same note. It glides back to its own after the mix.
fn in_tune(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, duration: i64, s: &AutoMixSettings) {
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return };
    if !p.keep_pitch || !s.filter_effects || tail.tuning == 0.0 || head.tuning == 0.0 {
        return;
    }
    // Keys and notes are named against each song's own tuning: two in one key are this far apart, even past half a semitone.
    let off = f64::from(tail.tuning - head.tuning);
    let semitones = p.in_key.map_or(0.0, |k| f64::from(k.semitones)) + off;
    if off.abs() < OUT_OF_TUNE {
        return;
    }
    if let Some(ramp_ms) = key_returns(p, semitones, b, if duration > 0 { duration } else { b.duration_ms }, s.style) {
        p.in_key = Some(KeyShift { semitones: semitones as f32, ramp_ms });
        p.reason += &format!(", tuned by {:+.0} cents", off * 100.0);
    }
}

/// Two songs nearer than this in tuning are left as they are, semitones.
const OUT_OF_TUNE: f64 = 0.08;

/// Compare finished mixes within one style. A DJ can also choose a
/// clean handoff at the original tempos if both pulses are known.
pub fn worth(out: &TrackAnalysis, inc: &TrackAnalysis, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> Option<f64> {
    assess(out, inc, out_duration_ms, in_duration_ms, s).score()
}

/// Keep the outcome of an expensive playback search for the final
/// comparison, even if the beat match itself could not be scored.
#[derive(Clone, Copy, Default)]
pub struct Assessment {
    /// The musical fit before any learned outcome adjustment. Preserve
    /// abstentions separately from a measured score of zero.
    pub musical_fit: Option<f64>,
    pub playback: Option<PlaybackCheck>,
}

impl Assessment {
    pub fn score(&self) -> Option<f64> {
        let performance = self.playback.and_then(|check| check.performance);
        self.musical_fit.map(|base| base + performance.as_ref().map_or(0.0, Performance::adjustment))
    }
}

#[derive(Clone, Copy)]
pub struct PlaybackCheck {
    pub kind: TransitionKind,
    pub clear_pickup: bool,
    pub performance: Option<Performance>,
}

pub fn assess(out: &TrackAnalysis, inc: &TrackAnalysis, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> Assessment {
    // The full DJ run can trade phrases and move the bass after the
    // initial search. Evaluate those repairs on the same pass as playback.
    let dj = s.style == MixStyle::Dj && s.keep_pitch && s.beat_match && s.filter_effects
        && !s.gapless && s.max_tempo_change_pct == MixStyle::Dj.tempo_pct();
    let search = if dj { Search::Playback } else { Search::Shuffle };
    let selection = planned(Some(out), Some(inc), out_duration_ms, in_duration_ms, s, search, None);
    let base = selection.grade(out, inc, s);
    let p = selection.plan;
    if !dj { return Assessment { musical_fit: base, playback: None }; }
    let performance = Performance::scored(out, inc, &p, base);
    let clear_pickup = inc.vocal_end_ms <= inc.vocal_start_ms || before_first_line(&p, inc.vocal_start_ms);
    Assessment {
        musical_fit: base,
        playback: Some(PlaybackCheck { kind: p.kind, clear_pickup, performance }),
    }
}

fn grade(p: &TransitionPlan, found: Option<Found>, out: &TrackAnalysis, inc: &TrackAnalysis, s: &AutoMixSettings) -> Option<f64> {
    if s.style == MixStyle::Dj && s.beat_match && !p.kind.beat_matched() {
        return audition::unaligned(p, out, inc, s.match_loudness);
    }
    let found = found.filter(|_| p.kind.beat_matched())?;
    if s.style == MixStyle::ShortBlend { return Some(found.worth); }
    let (base, heard) = liking(p, out, inc, found.lands, s.match_loudness);
    let Some(landing) = audition::landing(p, out, inc, s.match_loudness) else { return Some(base) };
    let score = rank_handoff(base, found.worth, landing.lift, heard.map(|h| h.cost()));
    let bonus = heard.filter(|_| score >= 0.25)
        .and_then(|h| landing.groove(p, inc, h, found.worth))
        .filter(|_| warp::apart_s(p, out, inc) <= 0.4);
    // Two bands can play together for bars. Penalize the overlap
    // only when the old riff also competes with the new singer.
    let grade = score + bonus.unwrap_or(0.0);
    let Some(h) = heard.filter(|_| grade < 1.6) else { return Some(grade) };
    let pressure = audition::verse::competition(p, out, inc, s.match_loudness);
    Some(grade - masking_cost(grade, h, pressure))
}

/// The opening words can be buried even on a short handoff. Measure
/// the time the riff competes with the singer, not just how long both
/// bands play. A strong continuing groove can support a short answer.
fn masking_cost(grade: f64, h: ear::Heard, pressure: f64) -> f64 {
    let sustained = if h.blend_s >= 8.0 { 0.4 } else { 0.0 };
    (0.6 + (sustained - 0.6) * h.drive) * pressure * ((1.6 - grade) / 0.6).clamp(0.0, 1.0)
}

/// Contrast favors a dramatic entrance. Check it against the phrase
/// fit and the cost of the finished mix. A swell can otherwise win
/// even if the first word is buried or the bass disappears. Limit
/// disagreement to a quarter grade so a single estimate cannot
/// overturn an already clear preference between two candidates.
fn rank_handoff(base: f64, phrase: f64, lift: f64, cost: Option<f64>) -> f64 {
    let contrast = 0.55 * base + 0.024 * phrase.clamp(-30.0, 0.0) + 0.12 * lift + 0.8;
    let Some(cost) = cost else { return contrast };
    let balance = 0.50 * base + 0.04 * phrase.clamp(-24.0, 6.0)
        + 0.08 * lift.clamp(-4.0, 3.0) - 0.025 * cost.min(25.0) + 1.2;
    contrast + (balance - contrast).clamp(-0.25, 0.25)
}

/// What listeners are expected to say of a DJ's mix `p`: 0 for bad, 1 for all right, 2 for good, 3 for one of the best.
/// Fitted to rated mixes. A window's own score does not say this: it chooses where two songs meet best, and how well
/// they can meet at all is another question.
fn liking(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, lands: bool, match_loudness: bool) -> (f64, Option<ear::Heard>) {
    // When the player levels the recordings, both enter at one
    // loudness. Otherwise the gain glide is already in deck_gains.
    let leveled = !match_loudness && a.lufs > -60.0 && b.lufs > -60.0;
    let heard = ear::Ear::of(a, b).map(|ear| ear.for_shuffle(p, leveled));
    let (from, to) = (p.in_heard_ms() as f64, p.out_heard_until_ms());
    let both_s = ((to - from) / 1000.0).clamp(0.0, 30.0);
    // How far both are off their own speeds.
    let bent = (p.out_ratio_at((from + to) / 2.0) - 1.0).abs() + (p.tempo_ratio - 1.0).abs();
    let quality = heard.map_or(0.25 * LIKED_MOMENT, |h| {
        // Keep a strong landing in contention, but do not let a
        // long overlap buy back a clipped line or a sustained hole.
        let interruption = h.cut_s + h.holes_s + (h.lull_s - 3.0).max(0.0);
        0.25 * h.moment + 0.45 * h.drive - 0.15 * h.voices_s.min(4.0) - 0.12 * interruption.min(4.0)
    });
    let grade = quality + if lands { 0.25 } else { 0.0 } + 0.018 * both_s - BENT_COST * (bent / BENT).min(1.0);
    (grade, heard)
}

/// The moment of a mix whose parts are not known, the middle of those rated.
const LIKED_MOMENT: f64 = 3.0;
/// The two songs this far off their own tempos together (a share) are heard to be.
const BENT: f64 = 0.1;
/// Of two clean mixes the steady one is better. Slowing down was rated higher only beside steady mixes that were not clean.
const BENT_COST: f64 = 0.3;

/// What [`made`] found of two songs matched on the beat besides their plan.
#[derive(Clone, Copy)]
struct Found {
    loose: bool,
    worth: f64,
    lands: bool,
    /// [`Matched::ear`].
    ear: Option<f64>,
}

/// What the search of a pair comes across besides its mix.
#[derive(Default)]
struct Beside {
    /// Whether to look for `waits` and `others`.
    playback: bool,
    /// A second mix that lets the old singer finish, where the first one takes them away ([`last_line`]).
    waits: Option<last_line::Mix>,
    /// Other finished arrangements and whether they made the original shortlist ([`second`]).
    others: Vec<(bool, last_line::Mix)>,
    /// The best mix left a phrase sooner that skipped too much of the old song, and its worth. It is never played, but the
    /// search would have preferred it, so what remains may be worse than no shared beat at all.
    refused: Option<(TransitionPlan, f64)>,
}

/// [`plan`]; `matched` is set where the songs were matched on the beat.
fn made(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, matched: &mut Option<Found>, mut beside: Option<&mut Beside>) -> TransitionPlan {
    let Room { out_dur, in_dur, max_len, .. } = room;
    if s.gapless {
        return blank(TransitionKind::Gapless, out_dur.max(0), 0, 0, "same album in order: gapless".into());
    }
    if out_dur <= 0 || in_dur <= 0 || max_len < MIN_FADE_MS {
        return blank(TransitionKind::Gapless, out_dur.max(0), 0, 0, "no room for a transition: gapless".into());
    }
    if out_dur.min(in_dur) < INTERLUDE_MS {
        return blank(TransitionKind::Gapless, out_dur, 0, 0, "an interlude plays whole: gapless".into());
    }
    let (mut a, mut b) = (usable(out, out_dur).map(at_end), usable(inc, in_dur).map(at_start));
    // Volume leveling plays both songs at one loudness: the incoming one is weighed as it is heard beside the other.
    if let Some((a, b)) = a.as_ref().zip(b.as_mut()).filter(|_| !s.match_loudness) {
        level_to(&mut b.0, a.0.lufs);
    }
    if let Some((b, _)) = b.as_mut().filter(|_| s.filter_effects) {
        bridge::protect_pickup(b);
    }
    if let Some((a, _, _)) = &mut a {
        // Silence detection rounds to whole blocks. A timed word can
        // finish inside the first quiet one. Don't follow stray lyrics
        // into a long silence or hold beyond a shorter stream.
        if !a.vocals.is_empty() && (1..=super::loudness::BLOCK_MS).contains(&(a.vocal_end_ms - a.silence_end_ms)) {
            a.silence_end_ms = a.vocal_end_ms;
        }
        a.silence_end_ms = a.silence_end_ms.min(out_dur);
        if let Some((sunk, gone)) = bridge::fades_from(a, s.style) {
            a.mixramp_end_ms = a.mixramp_end_ms.min(sunk);
            if s.style == MixStyle::Dj {
                a.silence_end_ms = a.silence_end_ms.min(sunk + bridge::DJ_FADE_MS);
            }
            if a.vocal_end_ms > sunk {
                // A DJ leaves on the bar it starts to fade in, whatever is sung through that bar.
                let line = if a.stop_ms <= 0 && sunk < gone && grid_ok(a) { Bars::leaving(a, 60_000.0 / a.bpm).before(sunk as f64).round() as i64 } else { sunk };
                a.vocal_end_ms = line.clamp((sunk - bar_ms(a).round() as i64).max(0), sunk);
                a.vocals.retain(|v| v.start_ms < sunk);
                a.outro_bars.iter_mut().filter(|b| b.start_ms >= gone).for_each(|b| b.voice = 0.0);
            }
        }
    }
    let slowing = |by: f64| a.as_ref().and_then(|(a, _, curve)| curve.as_ref()?.slows_from(bar_beats(a) as usize, by));
    let (slows, slows_far) = (slowing(super::curve::SLOWS_BY), slowing(super::curve::SLOWS_FAR));
    // A machine does not slow: what is heard as slower beats past its last one is its echo.
    let slows_far = slows_far.filter(|_| a.as_ref().is_some_and(|(a, ..)| a.stability < MACHINE_STABILITY));
    let room = Room { slows, ..room };
    // An end gridded by its beats: a mix on it is locked to them or not made.
    let by_beats = a.as_ref().is_some_and(|x| x.1 == Gridded::Beats) || b.as_ref().is_some_and(|x| x.1 == Gridded::Beats);
    let (a, b) = (a.as_ref().map(|x| &x.0), b.as_ref().map(|x| &x.0));
    if let Some(p) = a.zip(b).and_then(|(a, b)| moves::after_ring(a, b, room, s).or_else(|| bridge::over_bass(a, b, room, s))) {
        return p;
    }
    let hushed = a.zip(b).and_then(|(a, b)| bridge::across_stop(a, b, room, s).or_else(|| bridge::quiet_coda(a, b, room, s)));
    // A DJ mixes; two songs meeting in a quiet moment is what is left when nothing else can be made of them.
    if let Some(transition) = hushed.as_ref().filter(|_| s.style == MixStyle::ShortBlend) {
        return transition.clone();
    }
    let mut why_not = String::new();
    let verdict = a.zip(b).map(|(a, b)| pair_gate(a, b, out_dur));
    let short_cause = verdict.map(|v| if v.clash { v.cause } else { v.short_cause }).unwrap_or("");
    let short = !short_cause.is_empty();
    let mut locked = None;
    let mut poor: Option<Matched> = None;
    let mut line = None;
    let collect = beside.as_ref().is_some_and(|x| x.playback) && s.style == MixStyle::Dj && s.filter_effects;
    let mut second = Vec::new();
    let pairs = a.zip(b).zip(out.zip(inc));
    if let Some(((a, b), whole)) = pairs {
        if !s.beat_match {
            why_not = "beat matching off".into();
        } else if let Some(m) = (s.style == MixStyle::ShortBlend).then(|| other_stretches((a, None), (b, &other_grids(b, false, false)), room, s, short_cause, by_beats, whole)).flatten() {
            *matched = Some(m.found(false));
            return m.plan;
        } else if !grid_ok(a) || !grid_ok(b) {
            why_not = format!(
                "no reliable beat grid (out {:.0} BPM conf {:.2} stab {:.2}, in {:.0} BPM conf {:.2} stab {:.2}; needs conf ≥ {:.1}, stab ≥ {:.1})",
                a.bpm, a.bpm_confidence, a.stability, b.bpm, b.bpm_confidence, b.stability,
                MIN_BPM_CONFIDENCE, MIN_STABILITY
            );
        } else {
            match matched_pair((a, b), room, s, short_cause, by_beats, whole, collect) {
                Ok(mut m) => {
                    (line, second) = (m.waits.take(), std::mem::take(&mut m.second));
                    *matched = Some(m.found(false));
                    match m.fault(a, b, s) {
                        None if s.style == MixStyle::Dj && m.short() => {
                            why_not = format!("only {:.1} bars on one beat", m.bars);
                            locked = Some((m.finished(a, b, room, s), SHORT_WORTH));
                        }
                        // A poor one has to be better than what looser rules find.
                        None if s.style == MixStyle::Dj => poor = Some(m),
                        None => return m.finished(a, b, room, s),
                        Some(why) => {
                            why_not = why;
                            locked = Some((m.plan.clone(), LOCKED_WORTH));
                            // Nothing in it that the looser rules mind: it is one of theirs.
                            let own = Matched { shared_s: loose_both_s(a, b), cut_s: LOOSE_CUT_S, ..m };
                            poor = Some(own).filter(|m| s.style == MixStyle::Dj && !m.short() && m.fault(a, b, s).is_none());
                        }
                    }
                }
                Err(e) => why_not = e,
            }
        }
    }
    // Nothing clean of four bars: the two on one beat even so, over both their voices and however far apart in tempo.
    if let Some(((a, b), whole)) = pairs.filter(|_| s.style == MixStyle::Dj && s.beat_match) {
        let loose = Room { loose: true, slows: slows_far, ..room };
        // A different outgoing line cannot change the incoming grids.
        // Fit them once and avoid searching the same grid pair again
        // when all the alternatives were rejected.
        let incs = other_grids(b, false, true);
        let mix = |a: &TrackAnalysis, line: Option<i64>, over: Option<f64>, passed: Option<&mut second::Passed<'_>>| {
            let loose = Room { line, over, ..loose };
            other_stretches((a, passed), (b, &incs), loose, s, short_cause, by_beats, whole).filter(|m| !m.short())
        };
        let mut kept = collect.then(|| second::Passed::new(a));
        if let Some(kept) = &mut kept {
            if let Some(line) = line { kept.waits.strict(*line); }
            // Held to what the looser rules mind, as the best one of the strict rules is.
            let clean = |m: &Matched| Matched { shared_s: loose_both_s(a, b), cut_s: LOOSE_CUT_S, ..m.clone() }.fault(a, b, s).is_none();
            for m in second.into_iter().filter(|m| clean(m)) { kept.other(false, m); }
        }
        let own = poor.as_ref().map(|m| m.worth);
        let mut found = mix(a, None, own, kept.as_mut());
        let mut refused_line: Option<(TransitionPlan, f64)> = None;
        // A phrase retry clears gap and vocal metadata. If the new
        // opening can carry the last line, keep the known exit before
        // a hidden track. Two immediate voices still need a clear break.
        let keep_line = hidden_track(a, out_dur).is_some()
            && !sings_before(b, b.silence_start_ms as f64 + bar_ms(b));
        // Sung on to its end, it is left between two lines even so, before it is in no mix at all.
        for sung in [false, true] {
            if keep_line || sung && (own.is_some() || found.is_some()) {
                break;
            }
            for (left, line, cost) in left_sooner(a, out_dur, sung) {
                let over = found.as_ref().map(|f| f.worth).into_iter().chain(own).reduce(f64::max).map(|x| x + cost);
                let mut left_kept = kept.as_ref().map(|k| k.earlier(a));
                let sooner = mix(&left, Some(line), over, left_kept.as_mut());
                if let Some((kept, left)) = kept.as_mut().zip(left_kept) { kept.sooner(left, cost, |p| protection::keeps_ending(p, whole.0, whole.1, out_dur, room.slows)); }
                if let Some(m) = sooner.filter(|m| found.as_ref().is_none_or(|f| m.worth - cost > f.worth)) {
                    // Judged on the whole song: the shortened copy has forgotten what follows the exit.
                    if !protection::keeps_ending(&m.plan, whole.0, whole.1, out_dur, room.slows) {
                        if let Some(beside) = beside.as_mut().filter(|x| x.refused.as_ref().is_none_or(|r| m.worth - cost > r.1)) {
                            beside.refused = Some((m.plan, m.worth - cost));
                        }
                        continue;
                    }
                    // No shared beat is worth leaving a singer in the middle of a verse.
                    let verse = last_line::lost_s(&m.plan, whole.0) > SOONER_LOST_S;
                    if verse && found.is_none() { continue; }
                    if let Some(f) = found.as_ref().filter(|f| {
                        if verse { return true; }
                        if !last_line::trades_words(&m.plan, &f.plan, whole.0, whole.1) { return false; }
                        // A strict match can beat the loose one. Judge the opening against the
                        // mix that would win if we refused this retry.
                        let current = poor.as_ref().filter(|p| p.worth >= f.worth).unwrap_or(f);
                        m.worth - cost <= current.worth || !last_line::saves_opening(&m.plan, &current.plan, whole.0, whole.1)
                    }) {
                        // This retry would have compared a forced bend with the recorded tempos.
                        // Keep that comparison available when the old singer was heard to lose a line.
                        let worth = m.worth - cost;
                        if own.is_some_and(|strict| worth > strict) && beside.as_ref().is_some_and(|x| x.playback)
                            && refused_line.as_ref().is_none_or(|r| worth > r.1) && audition::density::steep_bend(&m.plan)
                            && whole.0.tail.as_ref().is_some_and(|tail| !tail.part(ear::VOICE).is_empty())
                            && last_line::lost_s(&m.plan, whole.0) > last_line::lost_s(&f.plan, whole.0) {
                            refused_line = Some((m.plan, worth));
                        }
                        continue;
                    }
                    let loses = audition::loses_ending(&m.plan, whole.0, whole.1);
                    if loses && audition::instrumental_opening(&m.plan, whole.1) { continue; }
                    // An overlap inferred from the stems can still lead
                    // to a switch that lets the last line finish. Keep
                    // that option in the race before discarding the cue.
                    if (loses || sung && bridge::cuts_refrain(&m.plan, a, b))
                        && ear::Ear::of(a, b).is_none_or(|ear| clearer_switch(&m.plan, a, b, room, s, &ear).is_none()) {
                        continue;
                    }
                    let mut plan = m.plan;
                    plan.reason += ", left a phrase sooner";
                    let before = found.replace(Matched { worth: m.worth - cost, plan, ..m });
                    if let Some((kept, m)) = kept.as_mut().zip(before) { kept.beaten(true, m); }
                }
            }
        }
        let mixed = match (found, poor) {
            (Some(m), Some(own)) if own.worth >= m.worth => {
                // A loose match already gets that comparison. Never displace a protected ending.
                if let Some(beside) = beside.as_mut().filter(|x| x.refused.is_none()) { beside.refused = refused_line; }
                if let Some(kept) = &mut kept { kept.beaten(true, m); }
                Some(own.finished(a, b, room, s))
            }
            (None, Some(own)) => Some(own.finished(a, b, room, s)),
            (Some(mut m), own) => {
                if let Some((kept, own)) = kept.as_mut().zip(own) { kept.beaten(false, own); }
                *matched = Some(m.found(true));
                m.plan.reason += ", mixed all the same";
                if !why_not.is_empty() {
                    m.plan.reason += &format!(" ({why_not})");
                }
                Some(m.plan)
            }
            (None, None) => None,
        };
        if let Some(mix) = mixed {
            let mix = closed(mix, matched, (a, b), whole, room, s);
            if let Some((beside, mut kept)) = beside.zip(kept).filter(|_| matched.is_some()) {
                let finish = |m: &Matched| m.finished(a, b, room, s);
                let close = |(p, found)| {
                    let mut found = Some(found);
                    let p = closed(p, &mut found, (a, b), whole, room, s);
                    found.map(|f| (p, Some(f)))
                };
                beside.others = kept.beside(&mix, a, b, finish).into_iter().filter_map(|(short, m)| Some((short, close(m)?))).collect();
                beside.waits = kept.waits.beside(&mix, finish).and_then(close);
            }
            return mix;
        }
    }
    if a.is_none() && b.is_none() {
        let dur = max_len.min(MAX_BLIND_FADE_MS);
        return blank(TransitionKind::EqualPowerFade, out_dur - dur, 0, dur, "not analysed: equal-power fade".into());
    }
    if let Some((a, b)) = a.zip(b).filter(|_| locked.is_none() && s.filter_effects && s.beat_match) {
        if s.style == MixStyle::Dj && room.slows.is_some() {
            if let Some(m) = moves::after_slowdown(a, b, room, s) {
                return m;
            }
        }
        if let Some(m) = bridge::closing_chord(a, b, room, s) {
            return m;
        }
    }
    // Not locked: every move the pair allows, and a fade, the best kept; the same move as last time costs.
    let mut candidates: Vec<Move> = Vec::new();
    let mut hit = None;
    let ear = a.zip(b).filter(|_| s.style == MixStyle::Dj).and_then(|(a, b)| ear::Ear::of(a, b));
    if let Some(a) = a {
        let pair = Pair { a, b, room, s, why_not: &why_not };
        candidates.extend(moves::stop(&pair));
        candidates.extend(moves::last_line(&pair));
        candidates.extend(moves::beatless_blend(&pair));
        match s.style {
            MixStyle::Dj => {
                hit = clean_switch(&pair, ear.as_ref(), |_| true);
                candidates.extend([moves::echo_out(&pair), moves::filter_out(&pair), moves::reverb_wash(&pair), moves::rise(&pair)].into_iter().flatten());
            }
            MixStyle::ShortBlend => candidates.extend([moves::melt(&pair), moves::afterglow(&pair), moves::rise(&pair)].into_iter().flatten()),
        }
    }
    let sung_both = verdict.is_some_and(|v| v.cause == VOCALS_OVERLAP);
    let gridded = s.beat_match && (a.is_some_and(grid_ok) || b.is_some_and(grid_ok));
    let fade = gridded.then(|| one_grid(a, b, room, s, short, &why_not)).flatten().unwrap_or_else(|| mixramp(a, b, room, s, &why_not));
    let mut fade = shape_fade(fade, a, b, s, sung_both, max_len);
    // The mids dipped only where the two bodies would crowd each other: two voices, or timbres far apart.
    if sung_both || verdict.is_some_and(|v| v.short_cause == TIMBRE_MISMATCH) {
        moves::dip_mids(&mut fade, s);
    }
    candidates.push(Move { plan: fade, worth: moves::FADE_WORTH });
    if let Some(b) = b {
        for m in &mut candidates {
            moves::pre_roll(&mut m.plan, b);
            if let Some(a) = a.filter(|_| s.filter_effects) {
                bridge::lead_pickup(&mut m.plan, a, b, room);
            }
        }
    }
    if let Some((a, b)) = a.zip(b).filter(|(a, _)| a.stop_ms <= 0) {
        leave_sooner(&mut candidates, a, b, room);
    }
    candidates.extend(locked.map(|(plan, worth)| Move { plan, worth }));
    candidates.extend(hushed.map(|plan| Move { plan, worth: moves::HUSHED_WORTH }));
    // Score each finished move once, including the time both leads would sing together.
    let entrance = hit.as_ref().and_then(|m| m.entrance);
    let hit = hit.map(|m| Move { plan: m.plan, worth: m.worth });
    let mut best: Option<(f64, TransitionPlan, bool)> = None;
    for (m, is_hit) in candidates.into_iter().map(|m| (m, false)).chain(hit.map(|m| (m, true))) {
        // One switch after another is still two songs; an effect heard twice is a trick.
        let repeat = if !is_hit && s.previous == Some(m.plan.kind) { moves::repeat_cost(m.plan.kind, s.style) } else { 0.0 };
        // Picked by its parts, a switch has been charged for its singers.
        let picked = a.zip(b).filter(|_| is_hit && ear.is_some());
        let sung = picked.map_or_else(|| sung_cost(&m.plan, a, b, s.style), |(_, b)| opening_cost(&m.plan, b, s.style));
        // Two grooves together are counted as they will be heard: an ending played out under the next song and a
        // bridge over a break both move the faders.
        let mut m = m;
        if !is_hit {
            finish_move(&mut m.plan, a, b, room, s);
        }
        // What an echo repeats and the word it steps back for were measured where it was made, not some bars sooner.
        if m.plan.kind == TransitionKind::EchoOut && a.zip(b).is_some_and(|(a, b)| !moves::still_fits(&mut m.plan, a, b, s)) {
            continue;
        }
        let grooves = a.zip(b).map_or(0.0, |(a, b)| (moves::grooves_together(&m.plan, a, b) - GROOVES_FREE_S).max(0.0));
        let sunk = match a.zip(b) {
            Some((a, b)) if s.style == MixStyle::Dj => {
                let gap = ear.as_ref().map(|e| e.hole(&m.plan)).or_else(|| bridge::sag(&m.plan, a, b));
                hole_cost(gap.unwrap_or_default())
            }
            Some((a, b)) => SAG_COST * bridge::sag(&m.plan, a, b).unwrap_or(0.0),
            None => 0.0,
        };
        let sinks = a.zip(b).filter(|_| s.style == MixStyle::Dj).map_or(0.0, |(a, b)| lands_under(&m.plan, a, b));
        // An exit made some bars sooner for a softer landing can end up on the last drop.
        let drop = a.zip(b).filter(|(a, b)| s.style == MixStyle::Dj && protection::covers_drop(&m.plan, a, b, room.out_dur)).map_or(0.0, |_| DROP_SKIP_COST);
        let net = m.worth - SINKS_COST * sinks - sunk - sung - repeat - drop - GROOVES_COST * grooves;
        if best.as_ref().is_none_or(|(score, ..)| net > *score) {
            best = Some((net, m.plan, is_hit));
        }
    }
    let (_, mut p, is_hit) = best.expect("a fade is always a candidate");
    if let Some(a) = a.filter(|_| is_hit) {
        moves::finish_hum(&mut p, a, room);
    }
    if let Some(((a, b), ear)) = a.zip(b).zip(ear.as_ref()).filter(|_| is_hit && p.kind == TransitionKind::MixRampFade) {
        let pair = Pair { a, b: Some(b), room, s, why_not: "" };
        if let Some(answer) = moves::over_fade(&pair, b, ear) { return answer; }
    }
    if let Some((a, b)) = a.zip(b).filter(|_| is_hit && p.kind == TransitionKind::ReverbWash) {
        let pair = Pair { a, b: Some(b), room, s, why_not: "" };
        if let Some(answer) = moves::after_last_note(&p, a, b, room, s) { return answer; }
        if let Some(answer) = moves::answer_ending(&p, &pair, b) { return answer; }
    }
    // Both constant grids are sound but a common beat is out of
    // reach. A build can still resolve on the old song's downbeat.
    if let Some((a, b)) = a.zip(b).filter(|_| !by_beats && !p.kind.beat_matched()) {
        if let Some(pickup) = moves::across_tempos(a, b, room, s) {
            return pickup;
        }
    }
    if let Some(blend) = a.zip(b).filter(|_| !is_hit).and_then(|(a, b)| bridge::blend_before_stop(&p, a, b, room, s)) {
        p = blend;
    }
    if s.style == MixStyle::Dj && s.filter_effects && p.kind == TransitionKind::MixRampFade {
        if let Some((a, b)) = out.zip(b) {
            bridge::quiet_intro(&mut p, a, b, room);
        }
        if let Some(b) = b.filter(|b| moves::starts_solo(b)) {
            bridge::lift_first_line(&mut p, b);
            // The mix grid shortens the vocal span at the start of
            // a recorded fade. Look for actual repeats on the recording.
            if let Some(answer) = out.and_then(|a| bridge::after_refrain(&p, a, room)) {
                p = answer;
            }
        }
    }
    if s.style == MixStyle::Dj && s.filter_effects {
        if let Some(end) = out.zip(b).and_then(|(a, b)| bridge::recorded_release(&p, a, b, room)) {
            p.lengthen(end);
            p.out_fade_end_ms = end;
            p.in_low_pass = None;
            p.reason.push_str(", through the recorded fade");
        }
        if let Some(((a, b), entrance)) = a.zip(b).zip(entrance).filter(|_| is_hit) {
            entrance.on_recording(&mut p, a, b, room, s, out.unwrap_or(a));
        } else if let Some((a, b)) = a.zip(b).filter(|_| !is_hit) {
            if let Some(line) = wash::finish(&p, a, b, room) {
                p = line;
            } else {
                handoff::at_stop(&mut p, a, b, room, s);
            }
        }
    }
    soften(&mut p);
    p.takeover_ms = a.zip(b).and_then(|(a, b)| bridge::takeover(&p, a, b));
    p
}

/// The finishing touches of a mix on the beat, on both ends as they were prepared for it. `matched` is cleared where another
/// move takes its place.
fn closed(mut mix: TransitionPlan, matched: &mut Option<Found>, (a, b): (&TrackAnalysis, &TrackAnalysis), whole: (&TrackAnalysis, &TrackAnalysis), room: Room, s: &AutoMixSettings) -> TransitionPlan {
    let Some(ear) = ear::Ear::of(a, b) else { return mix };
    if let Some(other) = clearer_switch(&mix, a, b, room, s, &ear) {
        *matched = None;
        return other;
    }
    if let Some(answer) = moves::after_last_note(&mix, a, b, room, s) {
        *matched = None;
        return answer;
    }
    if s.filter_effects {
        bridge::finish_response(&mut mix, a, b, room);
    }
    // Make room for the lead only after choosing the phrase.
    // Moving this earlier can change the very cues we measured.
    if let Some(mut pickup) = s.filter_effects.then(|| bridge::opening_line(&mix, a, b, &ear, drift_limit(s))).flatten() {
        pickup.takeover_ms = bridge::takeover(&pickup, a, b);
        return pickup;
    }
    if s.filter_effects && (ear.end_break(&mut mix, a, b, whole, room.in_dur, drift_limit(s))
        || ear.clear_lead(&mut mix, a, b, room.out_dur) || ear.after_line(&mut mix, a, b)) {
        mix.takeover_ms = bridge::takeover(&mix, a, b);
    }
    mix
}

/// Prefer the common beat unless it leaves a gap or two exposed singers.
/// Check the replacement with the same faders and parts as the beat match.
fn clearer_switch(mix: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, ear: &ear::Ear) -> Option<TransitionPlan> {
    if s.filter_effects {
        let pair = Pair { a, b: Some(b), room, s, why_not: VOCALS_OVERLAP };
        let held = mix.held_back.is_some_and(|h| h.part == crate::types::Part::Voice && h.at_ms - h.from_ms >= 1_000);
        if !held && mix.fader_ride.is_some_and(|r| !r.outgoing && r.db <= -6.0) {
            if let Some(pickup) = moves::over_fade(&pair, b, ear) { return Some(pickup); }
        }
        let alternate = if held {
            moves::trade_bar(mix, &pair, b).or_else(|| moves::last_bar(&pair, b)).or_else(|| moves::answer_on_kick(mix, &pair, b))
        } else {
            moves::after_signoff(mix, &pair, b)
                .or_else(|| moves::spoken_outro(mix, &pair, b))
                .or_else(|| moves::answer_chord(mix, &pair, b))
                .or_else(|| moves::answer_on_kick(mix, &pair, b))
        };
        if let Some(mut m) = alternate.filter(|m| ear.hole(m) <= HOLE_MATCHED_MOST && ear.hear(m).voices_s <= CLASH_LEAST_S) {
            m.takeover_ms = bridge::takeover(&m, a, b);
            return Some(m);
        }
    }
    let hole = ear.hole(mix);
    let gap = hole > HOLE_MATCHED_MOST;
    let before = (a.vocal_end_ms > mix.out_start_ms && b.vocal_end_ms > 0).then(|| ear.hear(mix));
    // A short call and response at the recorded tempo can work. Try
    // the intact recordings when separation still leaves several
    // competing lines, a loop crowds and then cuts the last word, or
    // a verse is sacrificed for an instrumental intro.
    let stretched = (mix.tempo_ratio - 1.0).abs() * 100.0 > VARISPEED_MAX_PCT;
    let verse = mix.out_unsung_from_ms.is_some_and(|at| sings_after(a, at as f64 + SUNG_BARS * bar_ms(a))
        && !sings_before(b, mix.in_start_ms as f64 + SUNG_BARS * bar_ms(b)));
    let hollow = before.is_some_and(|h| h.holes_s >= HOLLOW_S);
    let clash = hollow || before.is_some_and(|h| h.voices_s > CLASH_FREE_S
        || stretched && mix.in_loop.is_some() && h.voices_s > CLASH_LEAST_S && h.cut_s > LINE_LOST_S
        || stretched && mix.out_unsung_from_ms.is_some() && h.voices_s > CLASH_LEAST_S
            && (verse || h.clash_ms.is_some_and(|(first, last)| last - first > 4_000)));
    // If even the first bar of a solo line plays behind a closed
    // fader, try answering with it. Keep a direct cut to the drop on
    // a steady beat when the song opens with a short vocal tag.
    let bar = bar_ms(b);
    let buried = mix.in_start_ms as f64 + mix.in_song_ms(mix.in_heard_ms() as f64) > b.vocal_start_ms as f64 + bar
        && (mix.out_glide.is_some() || (b.vocal_start_ms - b.silence_start_ms) as f64 > bar / bar_beats(b) as f64)
        && moves::opens_on_voice(b) && moves::solo_pickup(b) && moves::strong_pickup(b);
    let solo = buried || moves::starts_solo(b)
        && (mix.in_fade_end_ms - mix.in_delay_ms > MIN_FADE_MS || mix.in_start_ms > b.vocal_start_ms + MIN_FADE_MS);
    if !gap && !clash && !solo {
        return None;
    }
    let why_not = if clash { VOCALS_OVERLAP } else if solo { "the first voice would be buried" } else { "on one beat both sink" };
    let pair = Pair { a, b: Some(b), room, s, why_not };
    if s.filter_effects && clash {
        if let Some(mut answer) = moves::after_return(&pair, b) {
            soften(&mut answer);
            // Until the old fader moves we're hearing the recorded pause
            // before the last word. Count any gap the switch itself makes.
            let heard = ear.hear(&answer);
            if ear.hole_from(&answer, answer.out_fade_start_ms) <= HOLE_MATCHED_MOST && heard.voices_s <= CLASH_LEAST_S
                && heard.cut_s <= LINE_LOST_S && opening_cost(&answer, b, s.style) <= OPENING_SUNG_COST {
                answer.takeover_ms = bridge::takeover(&answer, a, b);
                return Some(answer);
            }
        }
    }
    // Judge each possible handoff before choosing one. The highest
    // scoring switch can cut a line that the very next bar preserves.
    let backed = !clash && hole <= HOLE_FREE && mix.held_back.is_none()
        && !sings_after(a, mix.out_start_ms as f64) && mix.in_start_ms <= b.vocal_start_ms + MIN_FADE_MS;
    clean_switch(&pair, Some(ear), |x| {
        let opens_singing = buried || b.vocal_end_ms > 0 && b.vocal_start_ms <= x.plan.in_start_ms + MIN_FADE_MS;
        if x.opening > OPENING_SUNG_COST || !x.keeps_lines(a, b, before)
            || !clash && x.score <= SWITCH_LEAST && !(opens_singing && (solo || x.gap <= HOLE_FREE)) {
            return false;
        }
        // Keep a steady instrumental under the opening when a switch
        // would leave several seconds with nothing behind the voice.
        if backed && x.plan.opening.is_some() && ear.hole(x.plan) > HOLE_MATCHED_MOST {
            return false;
        }
        // A quiet coda can lead into the next instrumental pickup
        // without losing the line that follows. A bare voice after
        // the same pause would leave both songs without a beat.
        x.gap <= HOLE_MATCHED_MOST || hollow && x.plan.in_start_ms + MIN_FADE_MS < b.vocal_start_ms
            && x.plan.in_start_ms < b.silence_start_ms + MIN_FADE_MS
            && ear.hole_from(x.plan, x.plan.out_fade_start_ms) <= HOLE_MATCHED_MOST
    }).map(|mut m| {
        if m.plan.kind == TransitionKind::ReverbWash {
            if let Some(answer) = moves::answer_ending(&m.plan, &pair, b) {
                let heard = ear.hear(&answer);
                // A solo pickup can have its own rests after the handoff.
                let gap = if answer.in_start_ms > b.vocal_start_ms { ear.hole_at_entry(&answer) } else { ear.hole(&answer) };
                if heard.voices_s <= CLASH_LEAST_S && gap <= HOLE_MATCHED_MOST {
                    return answer;
                }
            }
        }
        if let Some(entrance) = m.entrance {
            entrance.shape(&mut m.plan, a, b, room, s);
            m.plan.takeover_ms = bridge::takeover(&m.plan, a, b);
        }
        m.plan
    })
}

/// One measurement supplies both the ranking and the limits a switch
/// has to meet to replace a mix on the beat.
struct Switch<'a> {
    plan: &'a TransitionPlan,
    heard: ear::Heard,
    gap: f64,
    opening: f64,
    score: f64,
}

impl Switch<'_> {
    fn keeps_lines(&self, a: &TrackAnalysis, b: &TrackAnalysis, before: Option<ear::Heard>) -> bool {
        let m = self.plan;
        let h = self.heard;
        let end = m.out_start_ms as f64 + m.out_heard_ms(m.out_fade_end_ms as f64);
        // A lyric timestamp can span a long instrumental tail. Check
        // for an actual lead where the old deck would go quiet.
        if before.is_some_and(|old| old.holes_s >= HOLLOW_S) && sings_after(a, end + MIN_FADE_MS as f64)
            && (moves::vocal_tail(a, end, bar_ms(a)) || a.vocals.iter().any(|v| v.start_ms as f64 > end))
        {
            return false;
        }
        if h.cut_s > LINE_LOST_S {
            // The cut estimate includes singing under the fade. Allow a
            // last word to trail off if it still finishes, loses less of
            // the line and clears several seconds of competing voices.
            return h.cut_s <= CLASH_FREE_S && h.voices_s <= CLASH_LEAST_S
                && before.is_some_and(|old| old.voices_s > CLASH_FREE_S && old.cut_s >= h.cut_s)
                && !sings_after(a, end) && !moves::vocal_tail(a, end, bar_ms(a));
        }
        // A breath before the first word can be shared when it lets
        // the two singers finish their lines in turn.
        h.voices_s <= CLASH_LEAST_S || h.voices_s <= CLASH_FREE_S
            && before.is_some_and(|old| old.holes_s >= HOLLOW_S || old.voices_s >= 3.0 * h.voices_s)
            && h.clash_ms.is_some_and(|(_, t)| m.in_start_ms as f64 + m.in_song_ms(t as f64) < b.vocal_start_ms as f64)
    }
}

struct SwitchScore {
    index: usize,
    score: f64,
    gap: f64,
}

/// What a DJ does with two songs that cannot play on one beat: the old one finishes, or is left whole at the end of a phrase,
/// and the next one hits on that beat. None where the next song has no such moment. Only then: of 33 rated mixes that were
/// not on one beat 73 % were bad, of 17 on one beat with a song bent by 16 % or more 12 %.
fn clean_switch(p: &Pair, ear: Option<&ear::Ear>, allow: impl Fn(Switch<'_>) -> bool) -> Option<moves::Segue> {
    let (a, b, style) = (p.a, p.b?, p.s.style);
    let solo = moves::starts_solo(b);
    let pickup = moves::solo_pickup(b);
    let early = pickup && moves::opens_on_voice(b);
    let lead = early && moves::strong_pickup(b);
    let mut choices = moves::segues(p);
    // The last loud block can be a hidden track. A switch timed to
    // that block sounds clean in isolation but leaves the entire gap
    // before it. Only leave early when the ending fits the skip budget.
    let hidden = hidden_track(a, p.room.out_dur);
    let scores: Vec<_> = choices.iter().enumerate().filter_map(|(index, m)| {
        if hidden.is_some_and(|(start, end)| {
            let from = m.plan.out_start_ms as f64;
            from + m.plan.in_heard_ms() as f64 > start + MIN_FADE_MS as f64
                || from + m.plan.out_held_ms() > end
        }) { return None; }
        if !protection::keeps_ending(&m.plan, a, b, p.room.out_dur, p.room.slows) || !protection::keeps_opening(&m.plan, b, p.room.in_dur) { return None; }
        let Some(ear) = ear else {
            let sung = sung_cost(&m.plan, Some(a), Some(b), style);
            let score = m.worth - sung - hole_cost(bridge::sag(&m.plan, a, b).unwrap_or_default());
            return Some(SwitchScore { index, score, gap: 0.0 });
        };
        let mut heard = ear::Heard { dip_db: 0.0, lull_s: 0.0, ..ear.hear(&m.plan) };
        // An unaccompanied first line brings the energy down by design.
        // Still count a gap between the songs, and any overlapping voices.
        let exposed = solo && m.plan.in_start_ms <= b.vocal_start_ms + MIN_FADE_MS
            || pickup && (0..=MIN_FADE_MS).contains(&(b.vocal_start_ms - m.plan.in_start_ms))
            || early && (heard.voices_s == 0.0 || lead)
                && m.plan.in_start_ms as f64 + m.plan.in_song_ms(m.plan.in_fade_end_ms as f64) <= b.vocal_start_ms as f64;
        if exposed {
            heard.falls_db = 0.0;
            heard.no_bass_s = 0.0;
        }
        let lifted = exposed && matches!(m.plan.opening, Some(crate::types::Opening::Lead { .. }));
        let gap = if lifted { ear.hole_at_entry(&m.plan) } else { ear.hole(&m.plan) };
        let opening = opening_cost(&m.plan, b, style);
        // When an instrumental ending carries the next song from its
        // start, a gap before the two meet costs as much as on the beat.
        let instrumental = !exposed && m.plan.in_start_ms < b.silence_start_ms + MIN_FADE_MS
            && a.exit_ms > 0 && a.exit_ms >= m.plan.out_start_ms - crate::types::Edge::LEVEL_MS
            && !sings_after(a, m.plan.out_start_ms as f64);
        let lost = if instrumental { HOLE_MATCHED_COST * (gap - HOLE_FREE).max(0.0) } else { hole_cost(gap) };
        let score = m.worth - (CLEAN_HEARD * heard.cost() + opening) - lost;
        allow(Switch { plan: &m.plan, heard, gap, opening, score }).then_some(SwitchScore { index, score, gap })
    }).collect();
    let best = scores.iter().max_by(|x, y| x.score.total_cmp(&y.score))?;
    let mut winner = pickup_on_fade(&choices, &scores, best, a, b);
    if winner != best.index {
        let earlier = scores.iter().map(|x| &choices[x.index]);
        if let Some(entrance) = handoff::earlier_bar(&choices[winner], earlier, a, b) {
            choices[winner].entrance = Some(entrance);
        }
    } else if let Some(exit) = handoff::before_refrain(&choices, &scores, best, a) {
        winner = exit;
    }
    let mut m = choices.swap_remove(winner);
    soften(&mut m.plan);
    m.plan.takeover_ms = bridge::takeover(&m.plan, a, b);
    Some(m)
}

/// A bare hit after a brief dip sounds like a cut. Count the first
/// part of the dip too when two instrumental pickups land the same
/// hit on the same beat. Keep the chosen phrase on both decks.
fn pickup_on_fade(choices: &[moves::Segue], scores: &[SwitchScore], best: &SwitchScore, a: &TrackAnalysis, b: &TrackAnalysis) -> usize {
    let m = &choices[best.index].plan;
    let dry = |p: &TransitionPlan| p.kind == TransitionKind::ReverbWash && p.reverb.is_none() && p.low_pass.is_none();
    let hit = m.in_start_ms + m.in_fade_end_ms - m.in_delay_ms;
    let at = m.out_start_ms + m.in_fade_end_ms;
    if best.gap <= 0.0 || !dry(m) || m.in_fade_end_ms - m.in_delay_ms > DECLICK_MS as i64
        || sings_before(b, hit as f64) || moves::first_lead(b).is_some_and(|t| t < hit)
        || !bridge::hit_levels(a, b, at, hit).is_some_and(|l| l.pickup >= 1.0 && l.attack >= 2.0) {
        return best.index;
    }
    let mut winner = (best.index, best.score);
    for candidate in scores {
        let p = &choices[candidate.index].plan;
        if candidate.gap >= best.gap || !dry(p) || p.in_fade_end_ms - p.in_delay_ms < MIN_FADE_MS || sings_after(a, p.out_start_ms as f64)
            || (p.out_start_ms + p.out_fade_start_ms).abs_diff(at) > 1
            || (p.in_start_ms + p.out_fade_start_ms - p.in_delay_ms).abs_diff(hit) > 1 {
            continue;
        }
        let covered = best.gap.min(HOLE_FREE) - candidate.gap.min(HOLE_FREE);
        let adjusted = candidate.score + HOLE_COST * covered;
        if adjusted > winner.1 { winner = (candidate.index, adjusted); }
    }
    winner.0
}

/// What a switch is worth at least to be made for a mix on the beat ([`HOLE_MATCHED_MOST`]).
const SWITCH_LEAST: f64 = 0.0;

/// What it costs a DJ's mix that everything sinks between the two songs, whichever of them is quiet there: that is heard as a
/// stop and a new start. A breath before a hit is free.
fn hole_cost(sunk: f64) -> f64 {
    HOLE_COST * (sunk - HOLE_FREE).max(0.0)
}

/// Per dB and second of that, and how much of it is a breath.
const HOLE_COST: f64 = 0.3;
const HOLE_FREE: f64 = 2.0;
/// The same in the score of a mix on the beat, where a breath before the drop was liked.
const HOLE_MATCHED_COST: f64 = 0.5;
const HOLE_MATCHED_FREE: f64 = 5.0;
/// And from here on it is none.
const HOLE_MATCHED_MOST: f64 = 8.0;

/// What how a switch is heard counts against that.
const CLEAN_HEARD: f64 = 0.2;

/// The same moves a few bars sooner where they sink, for a song whose ending dies before the next one is up. Whole
/// bars of it, so what lands on its downbeats still does.
fn leave_sooner(candidates: &mut Vec<Move>, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    use TransitionKind as K;
    let ending = Ending::of(a, room.out_dur);
    let bar = bar_ms(a);
    for i in 0..candidates.len() {
        let m = &candidates[i].plan;
        if !matches!(m.kind, K::MixRampFade | K::ReverbWash | K::FilterRide | K::FilterOut | K::EchoOut | K::BeatlessBlend) || bridge::sag(m, a, b).is_none_or(|s| s < SAG_FREE) {
            continue;
        }
        for bars in 1..=SOONER_BARS {
            let m = &candidates[i];
            let start = m.plan.out_start_ms - (bars as f64 * bar).round() as i64;
            if start < a.silence_start_ms || ending.skipped(start as f64 + m.plan.out_held_ms()) > MAX_SKIP_MS as f64 {
                break;
            }
            let reason = format!("{}, {bars} bars sooner", m.plan.reason);
            candidates.push(Move { plan: TransitionPlan { out_start_ms: start, reason, ..m.plan.clone() }, worth: m.worth });
        }
    }
}

/// The most a filter's cutoff moves, octaves a second, and between which cutoffs it is heard to, Hz. Faster, it is an
/// edge that runs down the song and not a song that steps back.
const SWEEP_OCTAVES: f32 = 0.8;
const SWEEP_HEARD_HZ: (f32, f32) = (60.0, 12_000.0);

/// Holds the filters to [`SWEEP_OCTAVES`], whatever the tempo made of the bars they were given. The outgoing song's stop
/// short of where they were going; the incoming song's start sooner, and less closed where that is not enough. The
/// quick exits, whose speed is the effect, stay.
fn soften(p: &mut TransitionPlan) {
    use TransitionKind as K;
    if matches!(p.kind, K::EchoOut | K::FilterOut | K::Brake | K::LoopRamp) {
        return;
    }
    let heard = |hz: f32| hz.clamp(SWEEP_HEARD_HZ.0, SWEEP_HEARD_HZ.1);
    let most = |s: &Sweep| 2f32.powf(SWEEP_OCTAVES * (s.end_ms - s.start_ms).max(0) as f32 / 1000.0);
    for s in [&mut p.low_pass, &mut p.high_pass].into_iter().flatten() {
        s.to_hz = if s.to_hz < s.from_hz { s.to_hz.max(heard(s.from_hz) / most(s)) } else { s.to_hz.min(heard(s.from_hz) * most(s)) };
    }
    let enters = p.in_heard_ms();
    for s in [&mut p.in_low_pass, &mut p.in_high_pass].into_iter().flatten() {
        let needs = (heard(s.to_hz) / heard(s.from_hz)).log2().abs() / SWEEP_OCTAVES * 1000.0;
        s.start_ms = s.start_ms.min((s.end_ms - needs.ceil() as i64).max(enters));
        s.from_hz = if s.from_hz < s.to_hz { s.from_hz.max(heard(s.to_hz) / most(s)) } else { s.from_hz.min(heard(s.to_hz) * most(s)) };
    }
}

/// A mix on the beat made ready to play. Seconds of the next song's singing that are not heard for it.
fn finish_matched(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Known) -> f64 {
    // What is left of the old song goes down slowly to its own end, not to a murmur at once.
    if let Some(tail) = p.out_tail.filter(|_| s.style == MixStyle::Dj) {
        let sung = |t: i64| sings_after(a, p.out_start_ms as f64 + p.out_heard_ms(t as f64)) && sings_before(b, p.in_start_ms as f64 + p.in_song_ms(tail.end_ms as f64));
        let bars = if sung(p.out_fade_end_ms) { LET_GO_BARS.0 } else { LET_GO_BARS.1 };
        // No further than its beats are known to hold: two grooves apart are for a murmur only.
        let kept = beats_hold(p, a, known.beats);
        let holds = if kept == i64::MAX { tail.end_ms } else { outro_in_mix(p, kept as f64) };
        let holds = holds.min(slows_at(p, room));
        let end = tail.end_ms.min(p.out_fade_end_ms + (bars * bar_ms(a)).round() as i64);
        // A grid can extend through a ringing chord after the drums have
        // stopped. Leave that stretched chord low under a new singer.
        let stretched = p.out_glide.is_some() || p.bend.is_some() || !p.out_rates.is_empty();
        let under_voice = stretched && kept == a.silence_end_ms && (1..kept).contains(&a.mixramp_end_ms)
            && outro_in_mix(p, a.mixramp_end_ms as f64) <= p.out_fade_end_ms
            && sings_before(b, p.in_start_ms as f64 + p.in_song_ms(end as f64));
        if !under_voice && end <= holds && end > p.out_fade_end_ms {
            p.out_tail = None;
            p.out_fade_end_ms = end;
        } else {
            // Never at once, though.
            p.out_fade_end_ms = p.out_fade_end_ms.max(p.out_fade_start_ms + bar_ms(a).round() as i64).min(tail.end_ms);
        }
    }
    let unheard = finish_mix(p, a, b, room, s, Some(known));
    soften(p);
    p.takeover_ms = bridge::takeover(p, a, b);
    unheard
}

/// A scored move made ready to play: its ending played out, the voices' faders, the lead cleared and the levels
/// bridged. A beat-matched one comes with the first two done.
fn finish_move(p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings) {
    if let Some(a) = a.filter(|_| !p.kind.beat_matched()) {
        play_out(p, a, b, room, s);
        if let Some(b) = b.filter(|_| matches!(p.kind, TransitionKind::FilterRide | TransitionKind::FilterOut | TransitionKind::ReverbWash)) {
            voice_faders(p, a, b, s);
        }
    }
    if let Some((a, b)) = a.zip(b) {
        let known = p.kind.beat_matched().then(|| (warp::Kept::of(a, b), ear::Ear::of(a, b)));
        finish_mix(p, a, b, room, s, known.as_ref().map(|(beats, ear)| Known { beats, ear: ear.as_ref() }));
    }
}

/// Seconds of the next song's singing that are not heard for it. `known` for a mix on the beat.
fn finish_mix(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Option<Known>) -> f64 {
    moves::clear_lead(p, a, b, s);
    // Two songs on one beat hold each other up: a room to fill a rest in one of them is a pulsing haze over both, and a
    // fader moved for it opens a hole in the mix.
    let alone = s.style == MixStyle::ShortBlend || !p.kind.beat_matched();
    if alone {
        moves::carry_break(p, a, b, s);
    }
    bridge::wait_for_the_next(p, a, b);
    bridge::open_once_alone(p, a, b);
    if s.filter_effects {
        if alone {
            bridge::support(p, a, b, room);
            bridge::finish_room(p, a, b);
        }
        bridge::lift(p, a, b, s.style);
        if s.style == MixStyle::Dj {
            return polish(p, a, b, room, s, known);
        }
    }
    0.0
}

/// A DJ's mix laid out, made to be heard as one: the bass handed over as soon as it may be, the old song let go over bars,
/// one singer at a time, the next song from under the old one. Seconds of the next song's singing not heard for it.
fn polish(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Option<Known>) -> f64 {
    bridge::swap_sooner(p, a, b);
    bridge::swap_once_free(p, a);
    let Some(Known { beats, ear }) = known.filter(|_| p.kind.beat_matched()) else {
        surface(p, a, b);
        return 0.0;
    };
    let_go_slowly(p, a, b, room, s, beats);
    let holds = holds_singers(s);
    let Some(ear) = ear else {
        // Up to the last word at full level, which the easing then turns down.
        let unheard = if holds { bridge::hold_singer(p, a, b, None) } else { 0.0 };
        surface(p, a, b);
        return unheard;
    };
    // As it is; with the next singer waiting; or with the next song let in later: whatever leaves one singer at a time and
    // no hole where the other one was.
    let mut best: Option<(f64, f64, TransitionPlan)> = None;
    let mut heard = |mut q: TransitionPlan, unheard: f64, late_s: f64| {
        surface(&mut q, a, b);
        let unheard = unheard + bridge::under_fader(&q, b, late_s > 0.0);
        let h = ear.hear(&q);
        // Where two sing, ms the next song has played: its tempo moves as the mix is laid out.
        let clash = h.clash_ms.filter(|_| h.voices_s > CLASH_LEAST_S).map(|(x, y)| (q.in_song_ms(x as f64), q.in_song_ms(y as f64)));
        let cost = h.cost() + unheard_cost(unheard) + SHORTEN_COST * late_s;
        if best.as_ref().is_none_or(|b| cost < b.0 - 1e-9) {
            best = Some((cost, unheard, q));
        }
        clash
    };
    let hold = |m: &mut TransitionPlan, (first, last): (f64, f64)| {
        let clash = (m.wall_of_in_song(first).round() as i64, m.wall_of_in_song(last).round() as i64);
        bridge::hold_singer(m, a, b, Some(clash))
    };
    if let Some(clash) = heard(p.clone(), 0.0, 0.0) {
        if let Some(reply) = bridge::answer(p, a, b, beats) {
            let late_s = (reply.in_heard_ms() - p.in_heard_ms()) as f64 / 1000.0;
            heard(reply, 0.0, late_s);
        }
        let mut held = p.clone();
        if holds {
            let unheard = hold(&mut held, clash);
            heard(held, unheard, 0.0);
        }
        let mut parted = p.clone();
        let together = p.wall_of_in_song(clash.0).round() as i64;
        if holds && s.part_singers && bridge::part_singers(&mut parted, a, b, together) {
            if let Some(clash) = heard(parted.clone(), 0.0, 0.0) {
                let unheard = hold(&mut parted, clash);
                heard(parted, unheard, 0.0);
            }
        }
        for bars in ENTER_LATER_BARS {
            let mut later = p.clone();
            let Some(unheard) = bridge::enter_later(&mut later, b, bars) else { continue };
            let late_s = (later.in_heard_ms() - p.in_heard_ms()) as f64 / 1000.0;
            if let Some(clash) = heard(later.clone(), unheard, late_s).filter(|_| holds) {
                let unheard = unheard + hold(&mut later, clash);
                heard(later, unheard, late_s);
            }
        }
    }
    let (_, unheard, q) = best.expect("as it is was heard");
    // After choosing the faders, try to keep the whole opening line.
    if let Some(reply) = bridge::after_fade(&q, a, b, beats) {
        let before = ear.hear(&q);
        let after = ear.hear(&reply);
        if after.voices_s <= before.voices_s && after.cut_s <= before.cut_s && after.lull_s <= before.lull_s
            && after.no_bass_s <= before.no_bass_s.max(2.0) && after.dip_db >= before.dip_db.min(-4.0)
        {
            *p = reply;
            return 0.0;
        }
    }
    *p = q;
    unheard
}

/// The last touches of a DJ's mix: the old song eased out, two voices kept apart, the next song held to its tempo and brought
/// up from under the old one.
fn surface(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    if p.kind.beat_matched() {
        ease_out(p, a);
        bridge::keep_voices_apart(p, a, b);
        hold_tempo(p);
    }
    bridge::present(p, a, b);
    bridge::come_under(p, a, b);
}

/// Two voices for less than this are one taking over from the other, seconds.
const CLASH_LEAST_S: f64 = 0.6;
/// Bars before the takeover at which the next song can enter instead.
const ENTER_LATER_BARS: [f64; 4] = [8.0, 4.0, 2.0, 1.0];
/// Prefer to keep a phrase when the alternatives sound about as good.
/// Per second the new song enters late or the old singer leaves early.
const SHORTEN_COST: f64 = 0.2;

/// What `s` seconds of the next song's singing not heard cost.
fn unheard_cost(s: f64) -> f64 {
    UNHEARD_COST * s + (MISSED_COST - UNHEARD_COST) * (s - MISSED_S).max(0.0)
}

/// A next song that follows the old one's beats goes back to its own tempo only once the old one is on its way out.
fn hold_tempo(p: &mut TransitionPlan) {
    let until = p.out_fade_end_ms as f64 - 0.25 * (p.out_fade_end_ms - p.out_fade_start_ms).max(0) as f64;
    let n = p.in_rates.len();
    // Anchor both edges of a vocal hold to the same words in the recording.
    let hold = p.held_back.map(|h| (p.in_song_ms(h.from_ms as f64), p.in_song_ms(h.at_ms as f64)));
    let [.., from, back] = p.in_rates.as_mut_slice() else { return };
    if back.speed != 1.0 || from.speed == 1.0 || from.at_ms >= until {
        return;
    }
    let held = crate::types::Rate { at_ms: until, speed: from.speed };
    back.at_ms += until - from.at_ms;
    p.in_rates.insert(n - 1, held);
    if let Some((mut h, (start, end))) = p.held_back.zip(hold) {
        h.at_ms = (p.wall_of_in_song(end).round() as i64).min(p.duration_ms);
        if h.part == crate::types::Part::Voice && h.from_ms > p.in_delay_ms && p.in_loop.is_none() {
            h.from_ms = (p.wall_of_in_song(start).round() as i64).min(h.at_ms);
        }
        p.held_back = Some(h);
    }
}

/// Sinking under both songs, per dB and second ([`bridge::sag`]); less than [`SAG_FREE`] is not worth another try.
const SAG_COST: f64 = 0.12;
const SAG_FREE: f64 = 2.0;
/// Sinking further, a mix on the beat is weighed against the other moves: two songs dying away on one beat.
const SAG_MOST: f64 = 25.0;
const SOONER_BARS: usize = 6;
/// A beat-matched mix's worth against the moves: over all of them, unless it lets more of the outgoing song's singing
/// go than they do.
const LOCKED_WORTH: f64 = 3.2;
/// A DJ's mix on the beat shorter than this many bars into nothing in particular, and what it is worth beside the moves
/// that need no shared beat.
const SHORT_BARS: f64 = 3.9;
const SHORT_MS: f64 = 5_000.0;
const SHORT_WORTH: f64 = 2.2;
/// Two grooves heard together unlocked ([`moves::grooves_together`]): free for the time a hand-off takes, then per
/// second, so a long blend of two songs that both drive is worth less than a quick one. A ride of eight bars landing
/// a drop loses to a tight one from about 5 s of it.
const GROOVES_FREE_S: f64 = 3.5;
const GROOVES_COST: f64 = 0.6;

/// Short words at a drum exit or during a fade can occupy less than
/// half a bar on both decks. Keep the two measured endpoints in play.
fn sung_ending(a: &TrackAnalysis) -> bool {
    if a.vocal_end_ms <= 0 || a.outro_bars.is_empty() {
        return false;
    }
    let bar = bar_ms(a);
    let beats = bar_beats(a);
    let near = |t: i64, bars: i64| t > 0 && (t - a.vocal_end_ms).abs() <= bars * bar as i64;
    // A synth attack can trip the endpoint detector at the drop.
    // Require a beat's worth of voice in a closing bar. During a fade
    // the last syllable can trail into a much quieter bar.
    let at = a.vocal_end_ms as f64 - bar / beats as f64;
    let voice = |t| moves::bar_at(&a.outro_bars, t).map_or(0.0, |b| b.voice * beats as f32);
    if a.stop_ms > 0 {
        near(a.stop_ms, 3) && (voice(at) >= 1.0 || moves::lead_voice(&a.outro_bars, at - bar))
    } else {
        (near(a.exit_ms, 2) || near(a.mixramp_end_ms, 3)) && voice(at) + voice(at - bar) >= 1.0
    }
}

/// What a move costs for the singing of `a` it cuts off and the two singers it plays at once.
fn sung_cost(p: &TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, style: MixStyle) -> f64 {
    let Some(a) = a else { return 0.0 };
    let cut = sung_cut_s(p, a, style);
    // The last measured bar can include a ringing note. Losing more than that
    // risks losing a whole line, even under a clean beat match.
    let line = (a.vocal_end_ms as f64 - (p.out_start_ms as f64 + p.out_held_ms()) - bar_ms(a)).max(0.0) / 1000.0;
    let overlap = b.map_or(0.0, |b| moves::lead_overlap(p, a, b));
    let words = b.map_or(0.0, |b| word_cost(a, b, p, cut, overlap, style) + opening_cost(p, b, style));
    SUNG_FADE_COST * cut + BOTH_SUNG_COST * (overlap + line) + words
}

/// Losing a beat of confirmed words costs the advantage of matching beats over
/// a plain fade. Use the same price when comparing two finished beat matches.
fn word_cost(a: &TrackAnalysis, b: &TrackAnalysis, p: &TransitionPlan, cut: f64, overlap: f64, style: MixStyle) -> f64 {
    // A window can avoid overlap by fading out before the last line
    // even starts. Charge for the missing line as well as a collision.
    let ending = sung_ending(a);
    let lost = if !a.vocals.is_empty() { cut } else if ending { cut * 0.5 } else { 0.0 };
    let beat = bar_ms(a) / bar_beats(a) as f64 / 1_000.0;
    let clash = if !a.vocals.is_empty() && !b.vocals.is_empty() {
        // A slow beat can cover several syllables. Allow a short handoff
        // at the end of the file, but prefer a clean fade to a longer clash.
        if overlap > MIN_FADE_MS as f64 / 1_000.0 { overlap.max(beat) } else { overlap }
    } else if ending || !a.vocals.is_empty() || !b.vocals.is_empty() {
        overlap * 0.5
    } else {
        0.0
    };
    // A DJ may cue a song at its hit past soft singing, for a price ([`opening_cost`]).
    let skipped = if b.vocals.is_empty() || style == MixStyle::Dj { 0.0 } else { (p.in_start_ms - b.vocal_start_ms).max(0) as f64 / 1000.0 };
    // Even part of a word is audible. Allow only the timing tolerance of a transient.
    let lost = if lost > 0.05 { lost.max(beat) } else { lost };
    (LOCKED_WORTH - moves::FADE_WORTH) * (lost + clash + skipped) / beat
}

/// What it costs a DJ's mix that the next song's first lines are never heard. A soft opening may go for the beat that
/// follows it, as long as it is no verse of its own. Lines over the beat are the song.
fn opening_cost(p: &TransitionPlan, b: &TrackAnalysis, style: MixStyle) -> f64 {
    if style != MixStyle::Dj {
        return 0.0;
    }
    let (from, bar) = (p.in_start_ms as f64, bar_ms(b));
    let (mut soft, mut beat) = (0.0, 0.0);
    for t in b.intro_bars.iter().map(|x| x.start_ms as f64).take_while(|&t| t < from) {
        let end = from.min(t + bar);
        let sung = if b.vocals.is_empty() {
            if moves::lead_voice(&b.intro_bars, t) { end - t } else { 0.0 }
        } else {
            b.vocals.iter().map(|x| (end.min(x.end_ms as f64) - t.max(x.start_ms as f64)).max(0.0)).sum()
        };
        *if moves::no_drums(b, t, t + bar) { &mut soft } else { &mut beat } += sung / 1000.0;
    }
    // A verse over sparse accompaniment still has a lead. Leave the
    // reduced price for a few quiet words before the music comes in.
    let quiet = if soft > 0.0 && b.head.as_ref().is_some_and(|head| {
        head.part(ear::VOICE).iter().take((p.in_start_ms / crate::types::Edge::LEVEL_MS).max(0) as usize)
            .filter(|&&v| -0.5 * f32::from(v) >= b.lufs - 12.0).count() as f64 * crate::types::Edge::LEVEL_MS as f64 >= bar
    }) { 0.0 } else { soft.min(OPENING_SOFT_S) };
    OPENING_SOFT_COST * quiet + OPENING_SUNG_COST * (soft - quiet + beat)
}

/// Per second of singing over the beat, of a soft opening, and how much of that is no verse yet.
const OPENING_SUNG_COST: f64 = 0.3;
const OPENING_SOFT_COST: f64 = 0.1;
const OPENING_SOFT_S: f64 = 8.0;

/// Seconds of `a`'s singing after `p` has faded it out: heard only under the next song, or not at all. A DJ's next song
/// is up already, so a word is lost under it from halfway down.
fn sung_cut_s(p: &TransitionPlan, a: &TrackAnalysis, style: MixStyle) -> f64 {
    if p.out_unsung_from_ms.is_some() {
        return 0.0;
    }
    let halfway = (p.out_fade_start_ms + p.out_fade_end_ms) as f64 / 2.0;
    let end = if style == MixStyle::Dj && p.kind.beat_matched() { p.out_start_ms as f64 + p.out_heard_ms(halfway) } else { faded_out(p).1 };
    if a.vocals.is_empty() {
        return (a.vocal_end_ms as f64 - end).max(0.0) / 1000.0;
    }
    a.vocals.iter().rev().take_while(|s| s.end_ms as f64 > end)
        .map(|s| s.end_ms as f64 - end.max(s.start_ms as f64)).sum::<f64>() / 1000.0
}

/// Seconds both leads of `p` sing at once, as it will be played: a DJ's next song waits with its singer.
fn both_sing_s(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> f64 {
    if s.style != MixStyle::Dj || !holds_singers(s) || !p.kind.beat_matched() {
        return moves::lead_overlap(p, a, b);
    }
    let mut p = p.clone();
    bridge::hold_singer(&mut p, a, b, None);
    moves::lead_overlap(&p, a, b)
}

/// Where `p`'s fade of the outgoing song ends: in the mix, and in the song, ms.
fn faded_out(p: &TransitionPlan) -> (i64, f64) {
    let dur = p.duration_ms;
    let end = if p.out_fade_start_ms < 0 || p.out_fade_end_ms < p.out_fade_start_ms { dur } else { p.out_fade_end_ms.min(dur) };
    (end, p.out_start_ms as f64 + p.out_heard_ms(end as f64))
}

/// How the outgoing song lets go of its ending. A fade it stops cold under ends on the stop: a stop heard under the
/// next song is a cut. Then, for DJ, it plays out its ending under the incoming one ([`TransitionPlan::out_tail`]),
/// as a DJ leaves it on low: where a mix lets it go before its music ends, its fade ends at [`TAIL_DB`] and it plays
/// on, drawn down to nothing, to the end of its music (of the music before a hidden track, where it turns quiet or
/// stops, and for two locked grooves no further than where it slows), [`TAIL_MAX_MS`] at most and within the longest
/// mix. Not where it stops before then anyway: after a brake, under a loop of its bars, or where an echo or a reverb
/// rings on for it. Nor, unlocked, where it would set its groove against the incoming one's (`b`) for more than
/// [`TAIL_GROOVES_S`]: an opening held back is no louder than an ending left on low. Nor where the incoming song,
/// in a matched key until the mix ends, could then not glide back to its own in time.
fn play_out(p: &mut TransitionPlan, a: &TrackAnalysis, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings) {
    // A loop round to the mix's end leaves nothing of the song to play out; one released goes on to it.
    if p.brake.is_some() || p.roll.is_some_and(|r| !r.incoming) || p.out_loop.is_some_and(|l| l.rounds.is_none()) || p.duration_ms <= 0 {
        return;
    }
    let ending = Ending::of(a, room.out_dur);
    let stop = ending.stop.map(|t| outro_in_mix(p, t));
    if let Some(at) = stop.filter(|&at| (0..at).contains(&p.out_fade_start_ms) && at < p.out_fade_end_ms) {
        // The last hit can fall away just before the singer releases a word.
        // If the music is still up, allow the existing fade to cover that release.
        // A held syllable can continue into the ring-out. Limit the
        // allowance to one short fade even if the estimate runs long.
        let near_word = a.vocals.is_empty() && a.vocal_end_ms > 0
            && (a.stop_ms - MIN_FADE_MS..=a.stop_ms + bar_ms(a) as i64).contains(&a.vocal_end_ms);
        let release = if near_word && a.mixramp_end_ms > a.stop_ms { MIN_FADE_MS } else { 0 };
        p.out_fade_end_ms = p.out_fade_end_ms.min(at + release);
    }
    if !profile(s.style).play_out || (p.echo.is_some() && !p.kind.beat_matched()) || p.reverb.is_some() {
        return;
    }
    let (fade_end, gone) = faded_out(p);
    if ending.stop.is_some_and(|t| t <= gone + 1.0) {
        return;
    }
    let mut end = ending.gap.map_or(ending.music_end, |(g0, _)| if g0 >= gone { g0 } else { ending.music_end });
    if a.mixramp_end_ms as f64 > gone {
        end = end.min(a.mixramp_end_ms as f64);
    }
    end = ending.stop.map_or(end, |t| t.min(end));
    if p.kind.beat_matched() {
        end = room.slows.filter(|&t| t > gone && t < ending.exit).map_or(end, |t| t.min(end));
    }
    let heard = outro_in_mix(p, end);
    let tail_end = heard.min(fade_end + TAIL_MAX_MS).min(room.max_len);
    if tail_end - fade_end < TAIL_MIN_MS {
        return;
    }
    let mut tailed = p.clone();
    tailed.out_fade_end_ms = fade_end;
    tailed.out_tail = Some(Tail { db: TAIL_DB, end_ms: tail_end });
    tailed.lengthen(tail_end);
    if let Some(b) = b.filter(|_| !p.kind.beat_matched()) {
        if moves::grooves_together(&tailed, a, b) - moves::grooves_together(p, a, b) > TAIL_GROOVES_S {
            return;
        }
        // A song in a matched key stays in it to the end of the mix: not past where it can still glide back in time.
        if p.in_key.is_some_and(|k| key_returns(&tailed, f64::from(k.semitones), b, room.in_dur, s.style).is_none()) {
            return;
        }
    }
    tailed.reason += ", its ending played out under the next song";
    *p = tailed;
}

/// Seconds of two grooves heard together an ending played out may add ([`moves::grooves_together`]).
const TAIL_GROOVES_S: f64 = 1.0;

/// The level an outgoing song's ending plays out at under the incoming one, against its own, dB: heard, not
/// competing.
const TAIL_DB: f32 = -12.0;
/// The longest and shortest ending played out, ms.
const TAIL_MAX_MS: i64 = 16_000;
const TAIL_MIN_MS: i64 = 1_000;

/// The song made to end where one of its last phrases does, that place, ms, and what it costs to leave it there: a DJ whose next song
/// finds nothing to go on in the last bars is out a phrase before them, between two lines and off a full bar. `sung`: also
/// where the next line begins under the next song.
fn left_sooner(a: &TrackAnalysis, duration: i64, sung: bool) -> Vec<(TrackAnalysis, i64, f64)> {
    if !grid_ok(a) {
        return Vec::new();
    }
    let (end, bar) = (music_end(a, duration), bar_ms(a));
    let bars = &a.outro_bars;
    let starts = phrase::starts(bars, false);
    // A long phrase has a line in its middle.
    let halves = starts.windows(2).filter(|w| w[1] - w[0] >= LONG_PHRASE).map(|w| w[0] + LONG_PHRASE / 2);
    starts.iter().copied().chain(halves).filter_map(|i| {
        let at = bars[i].start_ms;
        let sooner = end - at;
        if i < FULL_BARS || !(SOONER_MS.0..=SOONER_MS.1).contains(&sooner) {
            return None;
        }
        // The bars after it are the old song's under the next one: nobody is to sing there, or a line is cut off.
        let sings = if sung { None } else if a.vocals.is_empty() { bars[i..].iter().find(|x| x.voice >= SOONER_VOICE).map(|x| x.start_ms) } else { a.vocals.iter().find(|v| v.end_ms > at + 50).map(|v| v.start_ms) };
        let stays = sings.map_or(SOONER_STAYS_MS, |t| (t - at).min(SOONER_STAYS_MS));
        if (stays as f64) < SOONER_CLEAR_BARS * bar - 50.0 || level_from(bars, at as f64 - FULL_BARS as f64 * bar, bar)? < -SOONER_FULL_DB {
            return None;
        }
        let sung_to = bars[..i].iter().rposition(|x| x.voice >= SOONER_VOICE).map_or(at, |j| bars[j + 1].start_ms);
        let mut x = a.clone();
        x.silence_end_ms = at + stays;
        x.mixramp_end_ms = x.mixramp_end_ms.min(at);
        (x.stop_ms, x.exit_ms, x.gap_ms, x.gap_end_ms) = (0, 0, 0, 0);
        x.vocals.retain(|v| v.start_ms < at - 50);
        if x.vocal_end_ms > at {
            x.vocal_end_ms = x.vocals.last().map_or(sung_to.min(at), |v| v.end_ms);
        }
        x.outro_bars.iter_mut().filter(|b| b.start_ms >= at).for_each(|b| b.voice = 0.0);
        if x.outro_start_ms > at {
            x.outro_start_ms = 0;
        }
        if x.last_drop_ms > at {
            x.last_drop_ms = 0;
        }
        Some((x, at, SOONER_COST * sooner as f64 / 1000.0))
    }).collect()
}

/// Bars of a phrase with a line halfway.
const LONG_PHRASE: usize = 16;
/// The most measured singing such an exit may leave unheard, seconds: about two lines.
const SOONER_LOST_S: f64 = 8.0;
/// How far before its end such a phrase is, ms, how full the bars before it are, dB, and what each second of the song
/// left unplayed costs.
pub(crate) const SOONER_MS: (i64, i64) = (8_000, 45_000);
const SOONER_FULL_DB: f32 = 4.0;
/// How long it goes on under the next one after that place at most, where nobody sings, ms.
const SOONER_STAYS_MS: i64 = 16_000;
const SOONER_COST: f64 = 0.05;
/// Bars without a voice there have to be after it, and how much of one is a line.
const SOONER_CLEAR_BARS: f64 = 2.0;
const SOONER_VOICE: f32 = 0.3;

/// What a transition must fit in, ms: both songs' lengths and the longest overlap.
#[derive(Clone, Copy)]
struct Room {
    out_dur: i64,
    in_dur: i64,
    max_len: i64,
    /// Where the outgoing song starts slowing to its end (a ritardando), ms: two grooves locked together part there.
    slows: Option<f64>,
    /// A DJ's second try: four bars on one beat over both voices and a far tempo rather than none ([`LOOSE_STRETCH_PCT`],
    /// [`LOOSE_BOTH_S`]).
    loose: bool,
    /// Where the outgoing song hands over, ms, when it is left at a phrase before its end ([`left_sooner`]).
    line: Option<i64>,
    /// What a mix that was found already is worth: one that cannot be better need not be worked out.
    over: Option<f64>,
}

impl Room {
    fn new(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings) -> Self {
        let out_dur = if out_ms > 0 { out_ms } else { out.map_or(0, |a| a.duration_ms) };
        let in_dur = if in_ms > 0 { in_ms } else { inc.map_or(0, |a| a.duration_ms) };
        let limit = if s.max_transition_s.is_finite() { (s.max_transition_s.clamp(0.0, 60.0) * 1000.0) as i64 } else { 0 };
        // The last fader moves must fit the same limit as the chosen window.
        // A file can go on long after its music, and an overlap takes a third of the music at most.
        let in_music = usable(inc, in_dur).map(|b| music_end(b, in_dur) - b.silence_start_ms.max(0)).filter(|&ms| ms > 0).unwrap_or(in_dur);
        let max_len = limit.min(out_dur / 3).min(in_dur.min(in_music) / 3);
        Room { out_dur, in_dur, max_len, slows: None, loose: false, line: None, over: None }
    }
}

/// How far either song is moved off its tempo while it sings, percent, and how long both may, seconds, for a mix of four
/// bars where nothing cleaner gives one: listeners put the shared beat over both.
const LOOSE_STRETCH_PCT: f64 = 22.0;
const LOOSE_BOTH_S: f64 = 14.0;
/// The same where the words of both are known.
const LOOSE_WORDS_S: f64 = 2.0;
const LOOSE_BOTH_COST: f64 = 0.15;
/// A line or two over each other is part of a mix; from here on, seconds, it is a crowd, and what each more of it costs.
const LOOSE_CROWD_S: f64 = 8.0;
const LOOSE_CROWD_COST: f64 = 0.6;
/// Per dB and second it sinks: a hole is what listeners mind most in it.
const LOOSE_SAG_COST: f64 = 0.3;
/// How far under its song an opening is sung for another song's beat to go on under it, dB.
const HUSHED_OPENING_DB: f32 = 5.0;
/// The end of a last word let go under the next song, seconds.
const LOOSE_CUT_S: f64 = 0.3;

fn loose_both_s(a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    if a.vocals.is_empty() || b.vocals.is_empty() { LOOSE_BOTH_S } else { LOOSE_WORDS_S }
}

/// Two grids locked together.
struct Lock {
    /// What it has to fit in.
    room: Room,
    ratio: f64,
    pct: f64,
    bpm_a: f64,
    /// The incoming tempo folded to the outgoing octave.
    b_bpm: f64,
    /// Outgoing beat and bar, ms (the incoming ones too once stretched).
    beat: f64,
    bar: f64,
    dist: Option<i32>,
    mild_clash: bool,
    /// Keys at least [`KEY_FAR`] apart.
    far: bool,
    max_bars: i64,
    /// Largest change from native speed on either deck, as a fraction.
    limit: f64,
    /// Outgoing and incoming speeds when the gap is met halfway.
    split: Option<(f64, f64)>,
    /// An end is gridded by its beats ([`Gridded::Beats`]): a window must be found locked by them.
    must_lock: bool,
    /// Filters are on, so two voices can be kept apart.
    separate: bool,
    profile: &'static Profile,
    beats: warp::Kept,
    /// The incoming beat counts back through an opening without one ([`counts_back`]).
    back: bool,
    /// Both ends, where their parts are known.
    ear: Option<ear::Ear>,
}

/// How far a beat-matched mix goes, by [`MixStyle`].
struct Profile {
    /// Run-ups tried, bars, longest first.
    runups: &'static [i64],
    /// Run-up bars that add to a window's worth.
    runup_worth_bars: i64,
    /// What each of them is worth.
    runup_worth: f64,
    /// A phrase, bars: a run-up of whole phrases is worth more.
    phrase: i64,
    /// A quiet opening may be cued past for the drop ([`cues_past`]).
    cues_in: bool,
    /// Per dB the music sinks as the incoming song takes over ([`level_from`]).
    energy_cost: f64,
    /// A swap on a line of the outgoing sections, or after its last words.
    phrase_worth: f64,
    /// The mix may land where the incoming song starts to sing ([`Landing::Voice`]).
    lands_on_voice: bool,
    /// The longest mix, bars: keys the same or neighbours, two apart or a pair gate, clashing.
    most_bars: [i64; 3],
    /// An instrumental incoming opening may loop to make a run-up longer than it.
    in_loop: bool,
    /// The tempo glides between the songs over the mix's last bars, not after it.
    bend: bool,
    /// The incoming drop may land on the outgoing song's last one.
    double_drop: bool,
    /// The bass changes hands within a sixteenth on a drop, else over a bar.
    quick_drop_swap: bool,
    /// A plain fade hands the bass over ([`hand_over_bass_in_fade`]): the short blend keeps both, as its fades hold their level
    /// exactly.
    fade_swap: bool,
    /// The outgoing song thins out (a rising high-pass) over the bars before the incoming drop.
    riser: bool,
    /// The outgoing song fades over a bar at least after the swap, unless its music ends sooner.
    bar_tail: bool,
    /// A DJ's blend: both songs up at once for bars, the next one brought up to the old one's level under it
    /// ([`bridge::present`]), the bass changing hands on the landing and the old song left on after it.
    layers: bool,
    /// A plain fade's lengths when two songs cannot be locked, bars, tried in turn; the second when the pair gates
    /// shorten it.
    fade_bars: [&'static [i64]; 2],
    /// The outgoing song plays out its ending under the incoming one ([`play_out`]).
    play_out: bool,
    /// Per bar of looped outgoing slice heard again.
    loop_cost: f64,
    /// Per second of either song's singing under the run-up: a mix waits for the outgoing voice to end, or loops
    /// the bars after it, and swaps before the incoming voice starts.
    sung_under_cost: f64,
}

const SHORT_BLEND: Profile = Profile {
    runups: &[16, 12, 8, 6, 4, 2, 0],
    runup_worth_bars: 8,
    runup_worth: RUNUP_WORTH,
    phrase: 4,
    cues_in: false,
    energy_cost: 0.15,
    phrase_worth: PHRASE_WORTH,
    lands_on_voice: false,
    most_bars: [16, 8, 8],
    in_loop: false,
    bend: false,
    double_drop: false,
    quick_drop_swap: false,
    fade_swap: false,
    riser: false,
    bar_tail: false,
    layers: false,
    fade_bars: [&[8, 4], &[4]],
    play_out: false,
    loop_cost: 0.1,
    sung_under_cost: 0.0,
};

const DJ: Profile = Profile {
    runups: &[32, 24, 16, 12, 8, 6, 4, 2, 0],
    runup_worth_bars: 16,
    runup_worth: 1.6 * RUNUP_WORTH,
    phrase: 8,
    cues_in: true,
    energy_cost: 0.3,
    phrase_worth: 2.0 * PHRASE_WORTH,
    lands_on_voice: true,
    most_bars: [32, 24, 16],
    in_loop: true,
    bend: true,
    double_drop: true,
    quick_drop_swap: true,
    fade_swap: true,
    riser: true,
    bar_tail: true,
    layers: true,
    fade_bars: [&[8, 4], &[4]],
    play_out: true,
    loop_cost: 0.04,
    sung_under_cost: 0.03,
};

fn profile(style: MixStyle) -> &'static Profile {
    match style {
        MixStyle::ShortBlend => &SHORT_BLEND,
        MixStyle::Dj => &DJ,
    }
}

/// Keys far apart: the longest mix, bars (a run-up without chords aside).
const FAR_BARS: i64 = 4;
const DJ_FAR_BARS: i64 = 16;

/// Where in the incoming song the swap lands, best first.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Landing {
    /// `drop_ms`.
    Drop,
    /// The end of the intro, when it is not the drop.
    IntroEnd,
    /// Where the opening first plays at the song's full level for bars ([`fills_out`]), when neither of them says so.
    Full,
    /// The bar its singing starts in, after an instrumental opening: the new voice comes as the old song goes.
    Voice,
    /// Where a phrase of the opening starts ([`super::phrase`]), past its first bar and before its singing.
    Section,
    /// A four-bar line from the first downbeat.
    Phrase,
    /// The first downbeat: no run-up.
    Start,
}

impl Landing {
    fn worth(self) -> f64 {
        match self {
            Landing::Drop => 4.0,
            Landing::IntroEnd | Landing::Full => 3.0,
            Landing::Voice => 2.5,
            Landing::Section => 2.0,
            Landing::Phrase => 1.0,
            Landing::Start => 0.0,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Landing::Drop => "in on the drop",
            Landing::IntroEnd => "in at the end of the intro",
            Landing::Full => "in as it fills out",
            Landing::Voice => "in where it starts to sing",
            Landing::Section => "in on a new section",
            Landing::Phrase => "on a phrase line",
            Landing::Start => "straight in",
        }
    }
}

/// A candidate beat-matched window, ms: the outgoing song from `start` for `dur`, the incoming from `in_start`,
/// the bass swapping `swap` into it.
#[derive(Clone, Copy, Debug)]
struct Window {
    start: f64,
    dur: f64,
    swap: f64,
    in_start: f64,
    runup_bars: i64,
    landing: Landing,
    on_phrase: bool,
    /// The swap is on the bar where the outgoing singing ends.
    after_line: bool,
    /// Length of the looped outgoing slice, ms (0 for no loop), the song's own time played before it, and the rounds
    /// it plays again before the song goes on (None: until the mix ends).
    out_loop: f64,
    out_loop_at: f64,
    out_loop_rounds: Option<i64>,
    /// The incoming opening looped: bars, and the times it plays again.
    in_loop: Option<(i64, i64)>,
    /// The incoming drop lands on the outgoing song's last drop.
    double: bool,
    /// The incoming song sings in the run-up, and before the mix ends.
    runup_sung: bool,
    after_sung: bool,
    /// Where the incoming song starts to sing, ms into the mix.
    voice_at: f64,
    /// How much of its score is how it should sound ([`ear::Ear::guess`]).
    guess: f64,
    score: f64,
}

impl Window {
    /// The outgoing loop, as the plan carries it.
    fn out_loop(&self) -> Option<OutLoop> {
        (self.out_loop > 0.0).then(|| OutLoop { at_ms: self.out_loop_at.round() as i64, ms: self.out_loop.round() as i64, rounds: self.out_loop_rounds.map(|n| n as i32) })
    }

    /// The outgoing song's time heard `t` ms into the window, through its loop.
    fn out_at(&self, t: f64) -> f64 {
        self.start + self.out_loop().map_or(t, |l| l.heard(t))
    }
}

/// Score weights. Per second skipped of instrumental and of sung music, and per second of incoming intro heard
/// alone after the mix.
const SKIP_COST: f64 = 0.06;
const SKIP_SUNG_COST: f64 = 0.15;
const DIP_COST: f64 = 0.1;
/// Per bar of run-up (up to eight), and per bar of mix.
const RUNUP_WORTH: f64 = 0.1;
/// A DJ's next song needs this long to come up from under the old one, seconds, and what each second less costs: of the
/// rated mixes with four bars for it one in four was liked, of those with six and more every other one.
const RUNUP_LEAST_S: f64 = 11.0;
const SHORT_RUNUP_COST: f64 = 0.8;
/// Into a drop a short one does as well, and a DJ goes out of their way for one: of 48 rated mixes that landed on it 21
/// were liked, and the best; of 31 on a plain line or straight in, nine and none.
const SHORT_DROP_COST: f64 = 0.2;
const DROP_MORE_WORTH: f64 = 3.0;
/// An opening this many bars long ends where its singing starts.
const VOICE_OPENING_BARS: f64 = 4.0;
const LENGTH_WORTH: f64 = 0.1;
/// Swap on a four-bar line of the outgoing sections.
const PHRASE_WORTH: f64 = 0.5;
/// Per second of both songs singing at once.
const BOTH_SUNG_COST: f64 = 1.0;
/// Per second of outgoing singing faded under the incoming song after the swap.
const SUNG_FADE_COST: f64 = 0.1;
/// Skipping the incoming drop.
const DROP_SKIP_COST: f64 = 2.0;
/// Most bars of incoming opening played again.
const MAX_IN_LOOPED_BARS: i64 = 12;
/// Most times it goes round again: two bars heard more often become a stuck record.
const MAX_IN_REPEATS: i64 = 3;
/// The longest run-up made of them.
const LOOPED_RUNUP_BARS: i64 = 20;
/// The incoming song coming in already singing, past an instrumental opening.
const ENTER_SUNG_COST: f64 = 2.0;
/// Both drops together.
const DOUBLE_DROP_WORTH: f64 = 3.0;
/// Per second of outgoing silence under the run-up or before the mix.
const DEAD_AIR_COST: f64 = 0.2;
/// Swap on the outgoing exit.
const EXIT_WORTH: f64 = 0.5;
/// Run-up of whole four-bar phrases.
const PHRASE_START_WORTH: f64 = 0.3;
/// A run-up this far below the song's chord energy, dB, has no chords to clash.
const CHORDLESS_DB: f32 = 3.0;

fn set_matched_tempo(p: &mut TransitionPlan, k: &Lock, s: &AutoMixSettings) {
    p.tempo_ratio = k.ratio;
    p.keep_pitch = s.keep_pitch;
    if k.ratio != 1.0 {
        p.tempo_ramp_beats = if k.pct <= 2.0 { 16 } else { 32 };
        p.tempo_ramp_ms = (p.tempo_ramp_beats as f64 * (60_000.0 / k.b_bpm) / ((1.0 + k.ratio) / 2.0)).round() as i64;
    }
}

/// When the drums drop away under the last line, let the next song supply
/// them. The instrumental pickup must fill the coda, with its drop on the
/// release. Neither deck loops and the singer stays at the recorded tempo.
fn sung_coda(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, k: &Lock) -> Option<TransitionPlan> {
    let end = music_end(a, room.out_dur);
    let start = a.exit_ms;
    let len = end - start;
    if k.split.is_some() || room.slows.is_some_and(|t| t < end as f64) || start <= a.silence_start_ms || a.gap_ms > 0 || len > room.max_len
        || len <= 0 || (a.vocal_end_ms as f64) < end as f64 - k.bar
        || b.drop_ms <= 0 || b.drop_runup_tonal_db > -CHORDLESS_DB || sings_before(b, b.drop_ms as f64)
    {
        return None;
    }
    let bars = (len as f64 / k.bar).round() as usize;
    let bar_in = k.bar * k.ratio;
    let first = b.drop_ms as f64 - bars as f64 * bar_in;
    let near = |x: f64, y: f64| (x - y).abs() <= 0.25 * k.beat;
    let drop = b.drop_ms as f64;
    if bars < 2 || !near(bars as f64 * k.bar, len as f64) || (first - b.silence_start_ms as f64).abs() > 0.5 * k.beat
        || b.drop_ms + len > room.in_dur || !in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), start as f64, end as f64, k.beat)
        || !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), first, drop, k.beat * k.ratio)
        || !measured_or_beatless(&a.outro_bars, &a.outro_beats, &k.beats.out, start as f64, end as f64, k.bar, |_, _| false)
        || !measured_or_beatless(&b.intro_bars, &b.intro_beats, &k.beats.inc, first, drop, bar_in, |_, _| false)
        || !moves::unsung(b, &b.intro_bars, first, bars, bar_in)
        || !(0..bars).all(|i| moves::bar_at(&b.intro_bars, first + (i as f64 + 0.5) * bar_in).is_some_and(moves::kick))
    {
        return None;
    }
    // Open the fader just ahead of the downbeat to keep the attack of the first kick.
    let lead = ((first / k.ratio).floor() as i64).clamp(0, 50).min(room.max_len - len).min(start - a.silence_start_ms);
    let len = len + lead;
    let entry = (first - lead as f64 * k.ratio).round().max(0.0) as i64;
    let mut p = blank(TransitionKind::BeatMatched, start - lead, entry, len, "drums under the final line, drop at its end".into());
    set_matched_tempo(&mut p, k, s);
    p.in_gain_db = loudness_trim(Some(a), Some(b), s);
    p.in_fade_end_ms = lead.max(10);
    p.out_fade_start_ms = len - MIN_FADE_MS;
    // Transfer the low end across the phrase while leaving the voice open.
    if s.bass_swap {
        p.bass_swap = Some(BassSwap { at_ms: lead, len_ms: len - lead, cut_hz: BASS_CUT_HZ });
    }
    let lock = warp::lock(&mut p, a, b, k, lead as f64).ok()?;
    let drop = p.in_start_ms as f64 + p.in_song_ms(len as f64);
    (lock != warp::Locked::Unchecked && p.out_rates.is_empty() && near(drop, b.drop_ms as f64) && !sings_before(b, drop)).then_some(p)
}

/// Where a mix is heard part by part, that tells most of what is wrong with it: how it is laid out counts for less than its
/// share of a window's score, and what it lands on for more.
const HEARD_LAYOUT: f64 = 0.5;
const HEARD_LANDING: f64 = 1.4;

/// The beat-matched windows, best first: every incoming landing (drop, intro end, phrase lines, first downbeat)
/// against every downbeat of the outgoing song's last sixteen bars (and those before its exit, and its last drop for
/// a double drop), with the profile's run-ups down to none and tails of a beat to four bars. Windows over the skip
/// cap or that do not fit are dropped; the rest are scored.
fn drop_aligned(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, bpm_b: f64, k: &Lock) -> Vec<Window> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let (beat, bar, ratio) = (k.beat, k.bar, k.ratio);
    let ending = Ending::of(a, out_dur);
    let slows = room.slows.filter(|t| *t < ending.exit);
    let out_bars = Bars::leaving(a, beat);
    let downbeat_at = |t: f64| out_bars.before(t + 0.5 * beat);
    let exit = ending.leave(4.0 * bar);
    let prof = k.profile;
    let full = a.outro_bars.iter().rposition(|x| x.level_db >= -SINKS_DB).filter(|_| prof.layers);
    let sinks = full.map(|i| a.outro_bars.get(i + 1).map_or(ending.music_end, |x| x.start_ms as f64)).filter(|&t| ending.skipped(t) <= MAX_SKIP_MS as f64);
    // (where the swap lands, a double drop)
    let mut anchors: Vec<(f64, bool)> = Vec::new();
    for end in [Some(ending.music_end), Some(exit), slows].into_iter().flatten() {
        let last = downbeat_at(end);
        for back in 0..=16usize {
            let at = out_bars.back(last, back as i64);
            if anchors.iter().all(|(t, ..)| (t - at).abs() > 0.5 * beat) {
                anchors.push((at, false));
            }
        }
    }
    // Both drops at once: keys that blend, and not two voices over them.
    let both_sung = sings_after(a, a.last_drop_ms as f64) && sings_before(b, b.drop_ms as f64 + SUNG_BARS * bar_ms(b));
    if prof.double_drop && a.last_drop_ms > 0 && b.drop_ms > 0 && matches!(k.dist, Some(0 | 1)) && !both_sung {
        let at = downbeat_at(a.last_drop_ms as f64);
        anchors.retain(|(t, ..)| (t - at).abs() > 0.5 * beat);
        anchors.push((at, true));
    }
    // Where the outgoing song's phrases start ([`super::phrase`]): a swap there sounds like the song moving on.
    let a_phrases: Vec<f64> = phrase::starts(&a.outro_bars, false).into_iter().map(|i| a.outro_bars[i].start_ms as f64).collect();
    let on_line = |t: f64, from: f64| {
        let x = (t - from) / (4.0 * bar);
        (x - x.round()).abs() * 4.0 < 0.05
    };
    // The incoming song on its native grid.
    let beat_n = 60_000.0 / bpm_b;
    let bar_in = k.bar * ratio;
    let in_bars = Bars::entering(b, beat_n);
    let first = in_bars.from(b.silence_start_ms as f64);
    // Whether the incoming song's bars from the one at `t0` to the one at `t1` are whole.
    let in_whole_bars = |t0: f64, t1: f64| {
        let n = (in_bars.near(t1) - in_bars.near(t0)) / bar_in;
        (n - n.round()).abs() < 0.1
    };
    // An analysis cue snapped to the nearest incoming downbeat. An intro's end is where the music fills out, often on a
    // pickup a beat or two off the bar: landing on it would hold the two songs' bars apart through the whole mix. Where
    // no bar starts are known around it, a cue off the counted ones stays.
    let snap = |t: f64| -> f64 {
        let d = in_bars.near(t);
        if in_bars.heard_phase(t).is_some() || (d - t).abs() <= 0.5 * beat_n { d } else { t }
    };
    let drop = (b.drop_ms > 0).then(|| snap(b.drop_ms as f64));
    let intro_end = (b.intro_end_ms as f64 > first + 0.5 * bar_in).then(|| snap(b.intro_end_ms as f64));
    let arrival = drop.or(intro_end);
    let mut landings: Vec<(f64, Landing)> = Vec::new();
    if let Some(d) = drop {
        landings.push((d, Landing::Drop));
    }
    // Where the opening ends in a hit, it is one, whatever the analysis calls it.
    let lands = |d: f64, otherwise: Landing| if prof.riser && drop.is_none() && moves::hits(b, d) { Landing::Drop } else { otherwise };
    if let Some(d) = intro_end.filter(|i| drop.is_none_or(|d| (d - i).abs() > 0.5 * bar_in)) {
        landings.push((d, lands(d, Landing::IntroEnd)));
    }
    if let Some(d) = fills_out(b).map(snap).filter(|d| prof.lands_on_voice && *d > first + 0.5 * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in)) {
        landings.push((d, lands(d, Landing::Full)));
    }
    if prof.lands_on_voice && b.vocal_end_ms > 0 {
        let d = in_bars.near(b.vocal_start_ms as f64);
        if d >= first + (VOICE_OPENING_BARS - 0.5) * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Voice));
        }
    }
    // A new section of the opening, before its singing starts: one where it starts brings two voices together.
    for i in phrase::sections(&b.intro_bars, true) {
        let d = snap(b.intro_bars[i].start_ms as f64);
        let unsung = b.vocal_end_ms == 0 || d <= b.vocal_start_ms as f64 - 0.5 * beat_n;
        if unsung && d > first + 0.5 * bar_in && landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Section));
        }
    }
    for m in 1..=prof.most_bars[0] / 4 {
        let d = in_bars.near(first + (4 * m) as f64 * bar_in);
        if landings.iter().all(|(t, ..)| (t - d).abs() > 0.5 * bar_in) {
            landings.push((d, Landing::Phrase));
        }
    }
    landings.push((first, Landing::Start));
    // Where the outgoing singing ends and the incoming starts; a skip of singing costs the sung rate.
    let vocal_end = (a.vocal_end_ms > 0).then_some(a.vocal_end_ms as f64);
    let release = vocal_release(a) as f64;
    // Silence after the next song's music is no time left to play.
    let in_end_ms = music_end(b, in_dur) as f64;
    let separate = k.separate && !sung_ending(a);
    let vocal_start = (b.vocal_end_ms > 0).then_some(b.vocal_start_ms as f64);
    // A voice in a faint opening is no second one yet.
    let loud_start = vocal_start.map(|v| bridge::rises_at(b).map_or(v, |t| v.max(t as f64)));
    // An instrumental opening to come in on.
    let opening = vocal_start.is_some_and(|v| v > first + 0.5 * beat_n);

    let sung_start = vocal_start.is_some_and(|v| v < first + beat_n)
        && (!b.vocals.is_empty() || moves::lead_voice(&b.intro_bars, first + 0.5 * bar_in));
    let (out_beats, in_beats) = (&k.beats.out[..], &k.beats.inc[..]);
    // A fade-out past where the outgoing beats were measured: the band playing on, quieter, its grid with it.
    let fade_end = (if a.outro_grid_to_ms > 0 { Some(a.outro_grid_to_ms as f64) } else { out_beats.last().map(|x| x.at_ms as f64) }).and_then(|t| fades_out(a, t));
    let out_span = (a.outro_grid_from_ms, if a.outro_grid_to_ms > 0 { fade_end.map_or(a.outro_grid_to_ms, |f| a.outro_grid_to_ms.max(f.round() as i64)) } else { 0 });
    let drums_end = prof.layers.then(|| moves::drums_end(a)).flatten();
    let mut windows: Vec<Window> = Vec::new();
    for &(d, landing) in &landings {
        let after = level_from(&b.intro_bars, d, bar_in).unwrap_or(0.0);
        let runup_sung = sings_before(b, d - 0.5 * beat_n);
        for &(at, double) in &anchors {
            if double && landing != Landing::Drop {
                continue;
            }
            let on_phrase = (a.outro_start_ms > 0 && at >= a.outro_start_ms as f64 - 0.5 * beat && on_line(at, a.outro_start_ms as f64))
                || a_phrases.iter().any(|t| (t - at).abs() <= 0.5 * beat);
            let after_line = vocal_end.is_some_and(|v| (downbeat_at(v) - at).abs() <= 0.5 * beat);
            // An opening of an odd length goes round whole loops of its own.
            let lead = ((d - first) / bar_in).round() as i64;
            let odd: Vec<i64> = [4, 8, 12].map(|bars| lead + bars).into_iter().filter(|r| prof.in_loop && landing != Landing::Start && lead >= 4 && *r <= LOOPED_RUNUP_BARS && !prof.runups.contains(r)).collect();
            for &runup in prof.runups.iter().chain(&odd) {
                // Only the song's first bar comes in without a run-up: anywhere else that skips its opening.
                if (landing == Landing::Start) != (runup == 0) {
                    continue;
                }
                // A lead from the first beat needs the fader up there. A long run-up hides its first line: a DJ holds that
                // singer back and lands on the hit after it, and quiet singing before the band comes in is what the old
                // song's beat goes on under.
                let hushed = || matches!(landing, Landing::Drop | Landing::IntroEnd | Landing::Full)
                    && (prof.layers && can_hold_singers()
                        || room.loose && moves::mean_over(&b.intro_bars, first, d - 0.5 * bar_in, |x| x.level_db).is_some_and(|db| db <= -HUSHED_OPENING_DB));
                if sung_start && runup > 0 && !hushed() {
                    continue;
                }
                let mut in_start = d - runup as f64 * bar_in;
                // A song cut on its first beat has it at the file's first sample, give or take what a beat is measured by.
                if (-FILE_EDGE_MS..0.0).contains(&in_start) {
                    in_start = 0.0;
                }
                let mut in_loop = None;
                if in_start < (first - 0.5 * beat_n).max(0.0) {
                    // Too short an opening: loop its first bars to make up the rest, unless they are sung. Not to land on a
                    // line where nothing begins, the rest of a long quiet opening still to come.
                    let begins = landing != Landing::Phrase || vocal_start.is_some_and(|v| (v - d).abs() <= bar_in);
                    if !prof.in_loop || !begins {
                        continue;
                    }
                    let steady = |l: i64| b.steady_intro_ms == 0 || first + l as f64 * bar_in <= b.steady_intro_ms as f64 + 0.5 * beat_n;
                    // Where it sings is known; in a song that never does, its bars tell of a shout or a backing voice.
                    let unsung = |l: i64| if b.vocal_end_ms > 0 { !sings_before(b, first + l as f64 * bar_in - 0.5 * beat_n) } else { moves::unsung(b, &b.intro_bars, first, l as usize, bar_in) };
                    let fits = |l: i64| l <= lead && runup > lead && (runup - lead) % l == 0 && runup - lead <= MAX_IN_LOOPED_BARS.min(MAX_IN_REPEATS * l) && steady(l) && unsung(l) && moves::seamless(&b.intro_bars, first, l as usize, bar_in)
                        && (l >= 4 || moves::seam(&b.intro_bars, first, l as usize, bar_in).is_some()) && in_whole_bars(first, first + l as f64 * bar_in) && in_whole_bars(first, d);
                    match [8i64, 4, 2].into_iter().find(|&l| fits(l)) {
                        Some(l) => (in_start, in_loop) = (first.max(0.0), Some((l, (runup - lead) / l))),
                        None => continue,
                    }
                }
                if in_loop.is_none() && runup > 0 && !in_whole_bars(in_start, d) {
                    continue;
                }
                // Where the incoming song's `x` is heard, from the start of the mix.
                let (loop_song, loop_wall) = in_loop.map_or((0.0, 0.0), |(l, n)| (l as f64 * bar_in, (l * n) as f64 * bar));
                let heard_at = |x: f64| (x - in_start) / ratio + if x >= in_start + loop_song { loop_wall } else { 0.0 };
                let skip_in = (in_start - b.silence_start_ms as f64).max(0.0);
                let cued = skip_in > MAX_SKIP_MS as f64;
                if cued && !(prof.cues_in && matches!(landing, Landing::Drop | Landing::Full | Landing::IntroEnd) && cues_past(b, in_start)) {
                    continue;
                }
                // Keep a sung pickup before the first downbeat. Both decks start earlier by the
                // same wall time so every beat and the landing stay together.
                let pickup = if !cued && sings_before(b, in_start.round()) {
                    // Counted at twice its tempo to meet the other song, its own bar is two of these.
                    let whole = if room.loose { bar_in.max(bar_ms(b)) } else { bar_in };
                    if in_loop.is_some() || in_start > first + 0.5 * beat_n || in_start - b.vocal_start_ms as f64 > whole {
                        continue;
                    }
                    let lead = (in_start - b.silence_start_ms as f64).max(0.0);
                    if lead > whole {
                        continue;
                    }
                    lead / ratio
                } else {
                    0.0
                };
                // The outgoing song under the run-up: its own bars, or the four or eight before the swap looped (what
                // follows them skipped) from the run-up's start, or after its own bars round two or three times to land
                // on the swap at the slice's end, when they are not sung (a looped sung line sounds like a broken
                // record), keep their level (or the loop jumps each time round) and play at most
                // [`moves::MAX_LOOP_PLAYS`] times up to the swap: when its own bars are too few, or would lay the run-up
                // over its singing.
                let plain = at - runup as f64 * bar;
                let fits = plain - pickup >= a.silence_start_ms as f64;
                let over_singing = vocal_end.is_some_and(|v| plain < v) && prof.sung_under_cost > 0.0;
                // Played round to the mix's end only with nothing sung after it; landing on the swap at its end, it may
                // be released after its rounds instead, the song going on from there under the next one.
                let plays = |lb: i64, own: i64| (runup - own) as f64 / lb as f64;
                let looped = [8i64, 4]
                    .into_iter()
                    .flat_map(|lb| core::iter::once(0).chain((2..=moves::MAX_LOOP_PLAYS as i64).map(move |n| runup - n * lb).filter(|&own| own > 0)).map(move |own| (lb, own)))
                    .filter(|&(lb, own)| own >= 0 && runup - own > lb && plays(lb, own) <= moves::MAX_LOOP_PLAYS)
                    // Keep one deck moving instead of repeating the same
                    // two riffs. A drumless bed can trade one pass with
                    // the opening if their repeats never overlap.
                    .filter(|&(lb, own)| match in_loop {
                        Some((intro, n)) => n == 1 && lb == intro && own >= intro && runup - own <= 2 * lb
                            && a.tail.as_ref().is_some_and(|t| !t.part(ear::DRUMS).is_empty())
                            && !moves::drums_on(a, at - lb as f64 * bar, at),
                        // A loop under the first line should give way
                        // before it covers the whole verse.
                        None => !prof.layers || !runup_sung || d <= b.vocal_start_ms as f64 + 2.0 * bar_in,
                    })
                    .flat_map(|(lb, own)| {
                        let from = at - lb as f64 * bar;
                        let start = from - own as f64 * bar;
                        let clean = start >= a.silence_start_ms as f64
                            && moves::loopable(a, from, lb as usize, bar, |_| true)
                            && moves::seamless(&a.outro_bars, from, lb as usize, bar);
                        let to_end = clean && !sings_after(a, from);
                        let lands = (runup - own) % lb == 0;
                        let released = (clean && lands).then(|| Some((runup - own) / lb - 1));
                        [to_end.then_some(None), released].into_iter().flatten().map(move |rounds| (start, lb as f64 * bar, own as f64 * bar, rounds))
                    });
                // Met halfway, the outgoing song glides through the bars before the mix: not a loop of them.
                let looped = looped.filter(|_| (!fits || over_singing) && k.split.is_none() && pickup == 0.0);
                for (start, out_loop, out_loop_at, out_loop_rounds) in fits.then_some((plain, 0.0, 0.0, None)).into_iter().chain(looped) {
                // Looped to the mix's end, the song is left at the slice's end.
                let held_to_end = out_loop > 0.0 && out_loop_rounds.is_none();
                // A run-up without chords cannot clash: the pair's length cap then applies only after the swap.
                let neutral = landing == Landing::Drop && b.drop_runup_tonal_db <= -CHORDLESS_DB && !runup_sung;
                    for tail in [beat, bar, 2.0 * bar, 4.0 * bar, 8.0 * bar] {
                        if tail > 4.0 * bar && !prof.layers {
                            continue;
                        }
                        // A beat only where the song's music ends within the bar anyway, never under a loop.
                        if prof.bar_tail && tail < bar && (held_to_end || at + bar <= ending.music_end) {
                            continue;
                        }
                        // One last bar is enough for a direct exchange of leads. The last beat can
                        // ring out a little short of the next bar line at the end of the file.
                        let exchange = !room.loose && sung_start && after_line && tail == bar;
                        let tail = if exchange { tail.min(ending.music_end - at) } else { tail };
                        let dur = runup as f64 * bar + tail;
                        let bars = dur / bar;
                        let held = k.held_bars(dur);
                        let capped = if neutral { tail / bar } else { held };
                        let min_bars = if exchange { 1.0 - beat / bar } else if room.loose { FAR_TEMPO_BARS } else { 2.0 };
                        if bars < min_bars - 1e-6 || capped > k.max_bars as f64 + 0.3 || held > prof.most_bars[0] as f64 + 0.3 || dur + pickup > max_len as f64 {
                            continue;
                        }
                        let heard_end = if held_to_end { at } else { at + tail };
                        if slows.is_some_and(|t| heard_end > t + 0.5 * beat) {
                            continue;
                        }
                        let skip_out = ending.skipped(heard_end);
                        let cap = if double { DOUBLE_DROP_MAX_SKIP_MS } else { MAX_SKIP_MS };
                        if heard_end > out_dur as f64 || skip_out > cap as f64 {
                            continue;
                        }
                        // A DJ's next song has the floor before the old one sinks, a recorded fade or a breakdown.
                        // Straight in, it has it halfway.
                        let floor = if runup == 0 && bars >= FAR_TEMPO_BARS { at + 0.5 * dur } else { at };
                        if sinks.is_some_and(|t| floor > t + 0.5 * beat) {
                            continue;
                        }
                        // Left at a phrase's end, it hands over there and has bars to go down in.
                        if let Some(line) = room.line {
                            let over = if runup == 0 { (0.5 * bars).floor() * bar } else { 0.0 };
                            if (at + over - line as f64).abs() > 0.5 * beat || tail - over < SOONER_CLEAR_BARS * bar - 0.5 * beat {
                                continue;
                            }
                        }
                        // Not over music that is not there any more.
                        if room.loose && heard_end > ending.music_end + 0.5 * bar {
                            continue;
                        }
                        if (in_end_ms - in_start) < 2.0 * dur * ratio {
                            continue;
                        }
                        // Past a bar cut short its bars would fall between the other song's.
                        if tail >= bar && !in_whole_bars(d, d + tail * ratio) {
                            continue;
                        }
                        // Where an end's grid holds over a run of it only, the mix plays inside the run.
                        let in_end = in_start + (dur - loop_wall) * ratio;
                        // The handoff itself must be on the measured grid. A chord left after
                        // the last fill can play out over the new drums without extending it.
                        let lock_to = drums_end.map_or(heard_end, |end| heard_end.min(at.max(end as f64)));
                        if !in_grid(out_span, start, lock_to, beat) || !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), in_start, in_end, beat_n) {
                            continue;
                        }
                        // And where both ends' beats were measured, within a bar (an ending's last beat comes up to a bar
                        // before its music ends), or over bars with no beat: a grid carried over beats not measured drifts.
                        let out_silent = |g0: f64, g1: f64| ending.silence(g0, g1) >= g1 - g0 - 1.0 || fade_end.is_some_and(|f| g1 <= f);
                        let in_silent = |g0: f64, g1: f64| g1 <= b.silence_start_ms as f64 || (k.back && g0 >= b.intro_grid_from_ms as f64 - 0.5 * beat_n);
                        // Into its closing breakdown the old song is let go, its beats with it: the last fill before it is
                        // no beat to lock to.
                        let beats_to = if room.loose && ending.breakdown { lock_to.min((ending.exit - 0.75 * bar).max(at - bar)) } else { lock_to };
                        if !(room.loose && counts_on(a, &a.outro_beats, out_beats, start, beats_to)) && !measured_or_beatless(&a.outro_bars, &a.outro_beats, out_beats, start, beats_to, bar, out_silent)
                            || !(room.loose && counts_on(b, &b.intro_beats, in_beats, in_start, in_end)) && !measured_or_beatless(&b.intro_bars, &b.intro_beats, in_beats, if room.loose && in_start < first + bar_in { in_start.max(first + bar_in) } else { in_start }, in_end, bar_in, in_silent) {
                            continue;
                        }
                        // A quiet opening left out is missed less than music.
                        let mut score = landing.worth() - FAR_TEMPO_COST * (k.pct - 100.0 * k.limit).max(0.0) - SKIP_COST * (skip_out + if cued { 0.5 } else { 1.0 } * skip_in) / 1000.0;
                        // The energy: how far the next song is under the old one as it takes over.
                        let before = level_from(&a.outro_bars, start - FULL_BARS as f64 * bar, bar).unwrap_or(0.0);
                        score -= prof.energy_cost * f64::from(before.min(0.0) - after - ENERGY_FREE_DB).clamp(0.0, 10.0);
                        if let Some(arr) = arrival {
                            let lands = heard_at(arr);
                            if lands > dur {
                                score -= DIP_COST * (lands - dur) / 1000.0;
                            } else if lands < -0.5 * beat {
                                score -= DROP_SKIP_COST;
                            }
                        }
                        score += prof.runup_worth * runup.min(prof.runup_worth_bars) as f64 + LENGTH_WORTH * bars;
                        if prof.layers && runup > 0 {
                            let drops = landing == Landing::Drop;
                            score += if drops { DROP_MORE_WORTH } else { 0.0 };
                            score -= if drops { SHORT_DROP_COST } else { SHORT_RUNUP_COST } * (RUNUP_LEAST_S - runup as f64 * bar / 1000.0).max(0.0);
                        }
                        if runup > 0 && runup % prof.phrase == 0 {
                            score += PHRASE_START_WORTH;
                        }
                        if let Some((l, _)) = in_loop {
                            score += moves::SEAM_WORTH * moves::seam(&b.intro_bars, first, l as usize, bar_in).map_or(0.0, |s| (s - moves::SEAM_TYPICAL) as f64);
                        }
                        if double {
                            score += DOUBLE_DROP_WORTH;
                        }
                        if on_phrase || after_line {
                            score += prof.phrase_worth;
                        }
                        // A long instrumental blend can catch two phrase starts.
                        // Enter on the last drop, then trade bass on the next section.
                        if prof.layers && on_phrase && runup > 0 && runup % prof.phrase == 0
                            && a.last_drop_ms > 0 && (start - a.last_drop_ms as f64).abs() <= 0.5 * beat
                            && !sings_after(a, start) && !sings_before(b, in_end) {
                            score += prof.phrase_worth;
                        }
                        // The fill itself is a cue. Put the new kick on its last hit
                        // before the strings, so the two rhythms needn't compete.
                        if drums_end.is_some_and(|end| (at - end as f64).abs() <= 0.5 * beat) {
                            score += PHRASE_WORTH;
                        }
                        // Both songs singing at once, heard from the start of the mix: the outgoing song until its
                        // singing ends (none under a loop of unsung bars), the incoming from where it starts. A filtered
                        // voice still stands out against a cold stop.
                        // Under a loop its own bars before the slice are heard at once, what follows it after the swap.
                        let out_sung = vocal_end.map_or(0.0, |v| match out_loop > 0.0 {
                            true if v <= start + out_loop_at => (v - start).max(0.0),
                            true if out_loop_rounds.is_some() => (runup as f64 * bar + v - at).min(dur),
                            true => out_loop_at,
                            false => (release - start).clamp(0.0, dur),
                        });
                        let in_sung = loud_start.map_or(dur, |v| heard_at(v).clamp(0.0, dur));
                        let both_sung = (out_sung - in_sung - 1000.0 * shared_s(landing, a, b, prof)).max(0.0);
                        let held = k.separate && prof.layers && can_hold_singers();
                        score -= BOTH_SUNG_COST * both_sung / 1000.0 * if held { HELD_SUNG_SHARE } else if room.loose { LOOSE_BOTH_COST } else if separate { 0.5 } else { 1.0 };
                        if room.loose && !held {
                            score -= LOOSE_CROWD_COST * (both_sung / 1000.0 - LOOSE_CROWD_S).max(0.0);
                        }
                        // The incoming song comes in on its instrumental opening, when it has one: not already
                        // singing, and its voice, like the outgoing one, not under the run-up.
                        if opening {
                            if vocal_start.is_some_and(|v| in_start > v - 0.5 * beat_n) {
                                score -= ENTER_SUNG_COST;
                            }
                            score -= prof.sung_under_cost * (runup as f64 * bar - in_sung).max(0.0) / 1000.0;
                        }
                        if out_loop > 0.0 {
                            let again = out_loop_rounds.map_or(dur - out_loop_at - out_loop, |n| n as f64 * out_loop);
                            score -= prof.loop_cost * again / bar;
                            let from = start + out_loop_at;
                            score += moves::SEAM_WORTH * moves::seam(&a.outro_bars, from, (out_loop / bar).round() as usize, bar).map_or(0.0, |s| (s - moves::SEAM_TYPICAL) as f64);
                        }
                        // The outgoing singing: under the run-up, faded after the swap, and skipped (over the plain rate).
                        // Under a loop, its own bars before the slice under the run-up; released, what follows it faded
                        // after the swap, and skipped.
                        if let Some(v) = vocal_end.filter(|_| out_loop > 0.0) {
                            score -= prof.sung_under_cost * (v - start).clamp(0.0, out_loop_at) / 1000.0;
                            if out_loop_rounds.is_some() {
                                score -= SUNG_FADE_COST * (v.min(heard_end) - at).max(0.0) / 1000.0;
                                score -= (SKIP_SUNG_COST - SKIP_COST) * (v - heard_end).max(0.0) / 1000.0;
                            }
                        }
                        if let Some(v) = vocal_end.filter(|_| out_loop == 0.0) {
                            let swap_at = start + runup as f64 * bar;
                            // Prefer a tail long enough for the final reply over an earlier drop.
                            score -= BOTH_SUNG_COST * (release - (start + max_len as f64)).max(0.0) / 1000.0;
                            score -= BOTH_SUNG_COST * (release - heard_end).max(0.0) / 1000.0;
                            score -= prof.sung_under_cost * (v.min(swap_at) - start).max(0.0) / 1000.0;
                            score -= SUNG_FADE_COST * (v.min(heard_end) - swap_at).max(0.0) / 1000.0;
                            score -= (SKIP_SUNG_COST - SKIP_COST) * (v - heard_end).max(0.0) / 1000.0;
                        }
                        // Outgoing silence and closing breakdown under the run-up or before the mix.
                        let dead = ending.silence(start, at) + ending.silence(0.0, start).min(ending.gap.map_or(0.0, |(g0, g1)| g1 - g0));
                        score -= DEAD_AIR_COST * dead / 1000.0 + DIP_COST * (ending.coda(start, at) + ending.coda(0.0, start)) / 1000.0;
                        if exit < ending.music_end && (at - exit).abs() <= 0.5 * beat {
                            score += EXIT_WORTH;
                        }
                        // As near as can be told before the faders are laid.
                        let guess = k.ear.as_ref().map_or(0.0, |ear| -ear.guess((at, d), (runup as f64 * bar, tail), ratio).cost());
                        score += guess;
                        if prof.layers {
                            score -= LENGTH_COST * ((dur / 1000.0 - LENGTH_S.1).max(0.0) + (LENGTH_S.0 - dur / 1000.0).max(0.0));
                        }
                        if k.ear.is_some() {
                            let laid_out = score - guess - landing.worth();
                            score = HEARD_LANDING * landing.worth() + HEARD_LAYOUT * laid_out + guess;
                        }
                        {
                            windows.push(Window {
                                start: start - pickup,
                                dur: dur + pickup,
                                swap: runup as f64 * bar + pickup,
                                in_start: in_start - pickup * ratio,
                                runup_bars: runup,
                                landing,
                                on_phrase,
                                after_line,
                                out_loop,
                                out_loop_at,
                                out_loop_rounds,
                                in_loop,
                                double,
                                runup_sung,
                                after_sung: vocal_start.is_some_and(|v| heard_at(v) < dur),
                                voice_at: pickup + vocal_start.map_or(f64::MAX, heard_at),
                                guess,
                                score,
                            });
                        }
                    }
                }
            }
        }
    }
    if prof.layers && k.ear.is_none() {
        // No mix is heard for longer than it is.
        for w in &mut windows {
            w.score -= k.together_worth() * (TOGETHER_S - w.dur / 1000.0).max(0.0);
        }
    }
    // Stable, so of two equal scores the one found first stays ahead.
    windows.sort_by(|x, y| y.score.total_cmp(&x.score));
    windows
}

/// Maximum change from a song's own tempo as a fraction, capped at 2% for varispeed.
pub fn tempo_limit(s: &AutoMixSettings) -> f64 {
    let pct = f64::from(s.max_tempo_change_pct);
    if !pct.is_finite() {
        return 0.0;
    }
    pct.clamp(0.0, if s.keep_pitch { 12.0 } else { VARISPEED_MAX_PCT }) / 100.0
}

/// The DJ preset can follow a live beat two percentage points past
/// the shared tempo. A custom limit or varispeed also bounds the
/// corrections, including those made after moving the vocal pickup.
fn drift_limit(s: &AutoMixSettings) -> f64 {
    if s.style == MixStyle::Dj && s.keep_pitch && s.max_tempo_change_pct == MixStyle::Dj.tempo_pct() {
        DJ_DRIFT_LIMIT
    } else {
        tempo_limit(s)
    }
}

/// The widest tempo gap (a share) two songs are mixed on the beat over, met halfway past [`tempo_limit`].
pub(super) fn tempo_reach(s: &AutoMixSettings) -> f64 {
    let limit = tempo_limit(s);
    match s.style {
        _ if !s.keep_pitch => limit,
        _ if crosses_tempos(s) => (1.0 + drift_limit(s).min(NEXT_LIMIT)) / (1.0 - OLD_SLOWER) - 1.0,
        _ => limit.max((2.0 * limit).min(SPLIT_MAX_PCT / 100.0)),
    }
}

/// Whether tempos are shared out as a DJ does ([`gentle_tempo`]), unless a tighter limit was asked for.
fn crosses_tempos(s: &AutoMixSettings) -> bool {
    s.style == MixStyle::Dj && s.keep_pitch && tempo_limit(s) + 1e-6 >= f64::from(MixStyle::Dj.tempo_pct()) / 100.0
}

/// Closest common tempo to the geometric mean within both decks' limits.
/// A 10% slowdown takes an 11.1% speedup to undo. If the faster deck
/// hits the limit, ask the other for the rest and check it can oblige.
fn shared_tempo(ratio: f64, limit: f64) -> Option<(f64, f64)> {
    let fastest = 1.0 + limit;
    let incoming = ratio.sqrt().min(fastest).min(ratio * fastest);
    let outgoing = incoming / ratio;
    (incoming.min(outgoing) >= 1.0 - limit - 1e-9).then_some((outgoing, incoming))
}

/// A DJ's common tempo of two songs. The one everybody is listening to hardly moves, least of all faster, and the next one
/// does the rest: from about a tenth on a song is heard to hurry or drag. None for two further apart than that takes.
fn gentle_tempo(ratio: f64, faster: f64, limit: f64) -> Option<(f64, f64)> {
    let incoming = ratio.clamp(1.0 - NEXT_FREE, 1.0 + NEXT_FREE);
    let outgoing = (incoming / ratio).clamp(1.0 - OLD_SLOWER, 1.0 + faster);
    let incoming = ratio * outgoing;
    ((incoming - 1.0).abs() <= limit + 1e-9).then_some((outgoing, incoming))
}

/// How far the next song moves before the old one helps, and at most, and how far the old one is slowed down or sped up;
/// each a share of its tempo.
const NEXT_FREE: f64 = 0.08;
const NEXT_LIMIT: f64 = 0.12;
const DJ_DRIFT_LIMIT: f64 = 0.14;
const OLD_SLOWER: f64 = 0.08;
const OLD_FASTER: f64 = 0.04;
/// A little extra acceleration can carry the groove into a long instrumental opening.
/// Only try it when the usual split would leave the next song playing too slowly.
const FASTER_INTO_INTRO: f64 = 0.06;

/// Leave a long run-up for the incoming record. Check for an unlisted
/// vocal too, allowing up to a second of stray hits in the voice part.
fn instrumental_intro(b: &TrackAnalysis) -> bool {
    use crate::types::Edge;
    const RUN_UP_MS: i64 = 30_000;
    let Some(head) = &b.head else { return false };
    let from = (b.silence_start_ms / Edge::LEVEL_MS).max(0) as usize;
    let blocks = (RUN_UP_MS / Edge::LEVEL_MS) as usize;
    !sings_before(b, b.silence_start_ms as f64 + RUN_UP_MS as f64)
        && moves::first_lead(b).is_none_or(|t| t as f64 >= b.silence_start_ms as f64 + 2.0 * bar_ms(b))
        && head.part(ear::VOICE).get(from..from + blocks).is_some_and(|levels| {
            let sung = levels.iter().filter(|&&v| -0.5 * f32::from(v) >= b.lufs - 10.0).count();
            sung as i64 * Edge::LEVEL_MS <= 1_000
        })
}

fn room_to_accelerate(mut p: TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, max_change: f64) -> bool {
    // A short alternative grid can be tight even when both sets of drums
    // are audibly apart. Check the marks playback sees across the whole mix.
    let (left, right) = in_one_metre(a, b, p.kind == TransitionKind::BeatMatched);
    warp::settle(&mut p, &left, &right, max_change);
    let hand = p.bass_swap.map_or(p.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    let incoming = |t: i64| p.in_start_ms as f64 + p.in_song_ms(t as f64);
    let last = p.out_start_ms as f64 + p.out_heard_ms(p.out_fade_end_ms as f64);
    if !moves::no_drums(b, incoming(p.in_fade_end_ms), incoming(p.out_fade_end_ms)) && warp::apart_s(&p, a, b) > 2.0 * APART_FREE_S {
        return false;
    }
    // A held note can outlast the word timing. Conversely, an untimed
    // voice estimate can run into silence after the last audible block.
    let played_out = a.vocals.is_empty() && last + super::loudness::BLOCK_MS as f64 >= a.silence_end_ms as f64;
    p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS
        && !sings_before(b, incoming(hand) + 2.0 * bar_ms(b))
        && (played_out || !sings_after(a, last))
        && moves::sings_over(a, a.tail.as_ref(), true, last - 250.0, 10.0) == Some(false)
}

/// The two songs on one beat, the incoming one counted in half or double time where that brings it nearer. A tempo gap too
/// wide for one of them is shared out.
fn beat_matched(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, short_cause: &str, must_lock: bool, collect: bool) -> Result<Matched, String> {
    let (bpm_a, bpm_b) = (bpm_with_tag(a.bpm, s.out_tag_bpm), bpm_with_tag(b.bpm, s.in_tag_bpm));
    let b_bpm = fold(bpm_a, bpm_b);
    let mut ratio = if bpm_a > 0.0 && b_bpm > 0.0 && bpm_a.is_finite() && b_bpm.is_finite() { bpm_a / b_bpm } else { 1.0 };
    let pct = (ratio - 1.0).abs() * 100.0;
    let limit = tempo_limit(s);
    let max_pct = limit * 100.0;
    let prof = profile(s.style);
    let alone = if crosses_tempos(s) { 100.0 * NEXT_FREE } else { max_pct };
    let split = if pct <= alone + 1e-9 {
        None
    } else if crosses_tempos(s) {
        let next = drift_limit(s).min(NEXT_LIMIT);
        gentle_tempo(ratio, OLD_FASTER, next).or_else(|| {
            let extra = gentle_tempo(ratio, FASTER_INTO_INTRO, next)?;
            (s.filter_effects && room.line.is_none() && instrumental_intro(b)).then_some(extra)
        })
    } else if s.keep_pitch && pct <= (2.0 * max_pct).min(SPLIT_MAX_PCT) + 1e-9 {
        shared_tempo(ratio, limit)
    } else {
        None
    };
    if pct > alone + 1e-9 && split.is_none() {
        return Err(format!("tempo gap {pct:.1} % over the {max_pct:.1} % limit"));
    }
    if (ratio - 1.0).abs() < 0.0005 {
        ratio = 1.0;
    }
    let bpb = bar_beats(a);
    if bar_beats(b) != bpb {
        return Err(format!("metres differ ({}/4 against {}/4)", bpb, bar_beats(b)));
    }
    let beat_a = 60_000.0 / bpm_a;
    let bar = bpb as f64 * beat_a;
    // By Camelot distance: the profile's longest for 0-1, shorter for 2 or a pair gate (two sung ends among them:
    // the windows' score keeps the voices apart), shorter again for 3, a quick swap for keys far apart.
    let dist = camelot_dist(a, b);
    let mild_clash = dist.is_some_and(|d| d > 2);
    let far = dist.is_some_and(|d| d >= KEY_FAR);
    let max_bars = if far && prof.layers {
        // Four bars that leave a hole before the next song's beat are worse than eight in two keys.
        DJ_FAR_BARS
    } else if far {
        FAR_BARS
    } else if mild_clash {
        prof.most_bars[2]
    } else if !short_cause.is_empty() || dist == Some(2) {
        prof.most_bars[1]
    } else {
        prof.most_bars[0]
    };
    let k = Lock { room, ratio, pct, bpm_a, b_bpm, beat: beat_a, bar, dist, mild_clash, far, max_bars, limit, split, must_lock, separate: s.filter_effects, profile: prof, back: false, beats: warp::Kept::of(a, b), ear: ear::Ear::of(a, b).filter(|_| prof.layers) };
    let back = k.beats.inc.first().is_some_and(|x| b.intro_grid_from_ms > 0 && b.intro_grid_from_ms < x.at_ms && counts_back(b, x.at_ms, 60_000.0 / bpm_b));
    let k = Lock { back, ..k };
    if let Some(plan) = sung_coda(a, b, room, s, &k) {
        return Ok(Matched { worth: SUNG_CODA_WORTH, shared_s: 0.0, cut_s: 0.0, lands: false, needs_intro: false, bars: (plan.duration_ms - plan.in_heard_ms()) as f64 / k.bar, ms: (plan.duration_ms - plan.in_heard_ms()) as f64, plan, waits: None, second: Vec::new(), shortlisted: true, ear: None });
    }
    let windows = drop_aligned(a, b, room, bpm_b, &k);
    if windows.is_empty() {
        return Err("no bar-aligned window fits".into());
    }
    // The windows best first, each finished and locked to the beats; one that has to follow them beat by beat costs
    // for how far its tempo strays. A window scores no more finished than laid out, so the search stops at the first
    // that cannot beat the best found. One that cuts or covers singing is kept only for want of another.
    let needs_intro = crosses_tempos(s) && split.is_some_and(|(out, _)| out > 1.0 + OLD_FASTER);
    let mut best: Option<(bool, f64, Matched)> = None;
    let mut waits = last_line::Runner::new(a, s);
    let mut second = second::Runner::new(b);
    let mut why = String::new();
    // Where the beats parted: a window over the same stretch at the same places parts there too.
    let mut parted: Vec<&Window> = Vec::new();
    // What a window may be worth at most, however well it turns out to sound.
    let story = (s.style == MixStyle::Dj && s.filter_effects).then(|| story::Story::of(a, b));
    let most_of = |w: &Window| w.score - w.guess;
    let over = room.over.filter(|_| k.ear.is_some()).map_or(f64::NEG_INFINITY, |x| x - 1e-9);
    // What it costs to be heard. Relaxed and strict passes compete on the same scale.
    let side = |w: &Window, p: &TransitionPlan, cut: f64| {
        let mut sound = if prof.layers { heard_cost((a, b), p, &k, w.dur, cut, s, story.as_ref()) } else { Sound::default() };
        // A long tail after a drop cannot make up for a rushed
        // buildup. Withdraw the drop bonus here so the initial
        // shortlist still includes longer options on that phrase.
        let short = if prof.layers && !k.far && w.landing == Landing::Drop && !w.double
            && (1..3).contains(&w.runup_bars) && w.dur - w.swap >= k.bar {
            let missing = (RUNUP_LEAST_S - w.swap / 1000.0).max(0.0);
            let weight = if k.ear.is_some() { HEARD_LAYOUT } else { 1.0 };
            weight * (DROP_MORE_WORTH + (SHORT_RUNUP_COST - SHORT_DROP_COST) * missing)
        } else { 0.0 };
        sound.story = story.as_ref().map_or(0.0, |story| story.loss(p));
        sound.cost += short + sound.story;
        sound
    };
    let limits = |w: &Window| if room.loose { (loose_both_s(a, b), LOOSE_CUT_S) } else { (shared_s(w.landing, a, b, prof), 0.0) };
    let made = |w: &Window, worth: f64, ear: Option<f64>, plan: TransitionPlan| {
        let ((shared_s, cut_s), lands) = (limits(w), matches!(w.landing, Landing::Drop | Landing::IntroEnd | Landing::Full | Landing::Voice));
        Matched { worth, shared_s, cut_s, needs_intro, lands, bars: w.dur / k.bar, ms: w.dur, plan, waits: None, second: Vec::new(), shortlisted: true, ear }
    };
    for w in windows.iter().take(WINDOWS_TRIED) {
        if most_of(w) <= over {
            why = BEHIND.into();
            continue;
        }
        if best.as_ref().is_some_and(|b| b.0 && b.1 >= most_of(w)) {
            // The rest are sorted by the same.
            if k.ear.is_none() {
                break;
            }
            continue;
        }
        let same = |x: &&Window| {
            let shift = (w.start - x.start) - (w.in_start - x.in_start) / k.ratio;
            x.in_loop == w.in_loop && x.out_loop == w.out_loop && shift.abs() < 1.0 && w.start <= x.start + 1.0 && w.start + w.dur >= x.start + x.dur - 1.0
        };
        if parted.iter().any(same) {
            continue;
        }
        match finish_window(a, b, room, s, &k, w, short_cause) {
            Ok(p) => {
                let (shared, cut_s) = limits(w);
                let (cut, overlap) = ((sung_cut_s(&p, a, s.style) - cut_s).max(0.0), (both_sing_s(&p, a, b, s) - shared).max(0.0));
                let heard = a.vocals.is_empty() && b.vocals.is_empty() && (room.loose || !sung_ending(a));
                let opening = opening_cost(&p, b, s.style);
                let words = if heard { 0.0 } else { word_cost(a, b, &p, cut, overlap, s.style) } + opening;
                // Without the ear the best of the unclean ones is taken. A second of either then costs the same, or a
                // short clash would be traded for a whole line.
                let words = words + if prof.layers && k.ear.is_none() { BOTH_SUNG_COST * (cut + overlap) } else { 0.0 };
                let sunk = (bridge::sag(&p, a, b).unwrap_or(0.0) - SAG_FREE).max(0.0);
                // Heard part by part, what a lost line or two singers cost is known; else one without either comes first.
                let clean = k.ear.is_some() || cut <= 0.0 && overlap <= 0.0;
                let most = w.score - w.guess - WARP_COST_PER_PCT * warp::strain_pct(&p) - if prof.layers { tempo_cost(&p) } else { 0.0 } - words - if room.loose { LOOSE_SAG_COST } else { SAG_COST } * sunk;
                // How it is heard only ever costs: no need to work it out for one that is behind without.
                if overlap <= 0.0 { waits.offer(w, most, cut, &p, |plan| made(w, most, None, plan)); }
                if best.as_ref().is_some_and(|b| (clean, most) <= (b.0, b.1)) {
                    continue;
                }
                if most <= over {
                    why = BEHIND.into();
                    continue;
                }
                let sound = side(w, &p, cut);
                let net = most - sound.cost;
                let ear = sound.heard.map(|h| h.cost());
                let leads = best.as_ref().is_none_or(|b| (clean, net) > (b.0, b.1 + 1e-9));
                if let Some(heard) = sound.heard.filter(|_| collect) {
                    second.heard(w, net, second::Traits { heard, cut, overlap, opening, sway: warp::sway_pct(&p), strain: warp::strain_pct(&p), hole: sound.hole, apart: sound.apart, story: sound.story }, &p, leads);
                }
                if leads {
                    best = Some((clean, net, made(w, net, ear, p)));
                }
            }
            Err(e) => {
                if e.starts_with(warp::DRIFT) {
                    parted.push(w);
                }
                if why.is_empty() {
                    why = e;
                }
            }
        }
    }
    let mut m = best.map(|b| b.2).ok_or(why)?;
    m.waits = waits.beside(&m.plan, |w, p, cut| side(w, p, cut).cost);
    m.second = second.others(a).into_iter().map(|t| Matched { shortlisted: false, ..made(t.w, t.worth, Some(t.is.heard.cost()), t.plan) }).collect();
    if let Some(top) = m.second.iter_mut().max_by(|x, y| x.worth.total_cmp(&y.worth)) { top.shortlisted = true; }
    Ok(m)
}

/// Why there is no mix where another one is better than any here could be ([`Room::over`]).
const BEHIND: &str = "another mix is better";

/// What a DJ's mix `p` costs for how the next song's tempo moves.
fn tempo_cost(p: &TransitionPlan) -> f64 {
    SWAY_COST * (warp::sway_pct(p) - SWAY_FREE_PCT).max(0.0)
}

/// Count the bars the incoming singer would spend under a deep fader cut.
/// Only score long instrumental pickups where a different phrase can
/// bring in the voice. A late fade can skip a repeated call on purpose.
fn buried_bars(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let (Some(ride), Some(swap)) = (p.fader_ride, p.bass_swap) else { return 0.0 };
    if ride.outgoing || ride.approach.is_some() || ride.db > -6.0 || b.vocal_end_ms <= b.vocal_start_ms { return 0.0; }
    let bar = bar_ms(b);
    let bars = |t: i64| (p.in_song_ms(t as f64) + (p.in_start_ms - b.vocal_start_ms) as f64) / bar;
    if ((b.vocal_start_ms - b.silence_start_ms) as f64) < 5.0 * bar || bars(p.in_fade_start_ms) > 2.0 { return 0.0; }

    // A quick handoff can keep a moderate ride into the drop. When
    // both decks continue, leave a long build on its settled tempo.
    let tail = bars(p.out_fade_end_ms) - bars(swap.at_ms + swap.len_ms);
    let long_build = (b.drop_ms - b.vocal_start_ms) as f64 > 12.0 * bar && p.out_glide.is_some() && p.vocal_duck.is_none();
    // A pickup already delayed under a gradual tempo change can
    // be moved as a unit unless the long overlap calls for a new cue.
    if p.out_glide.is_some() && p.vocal_duck.is_some() && tail < 6.0
        && p.in_fade_start_ms > p.in_delay_ms + bar as i64 { return 0.0; }
    if tail < 2.0 && ride.db >= -6.0 || tail >= 2.0 && long_build { return 0.0; }
    let buried = (bars(swap.at_ms.min(ride.window.end_ms)) - 4.0).max(0.0);
    // A prepared riser may open the verse fully over the closing
    // drums. Score the entrance that the final pass will actually use.
    if buried > 0.0 && p.noise.is_some() && p.out_glide.is_some() {
        let mut opening = p.clone();
        bridge::open_verse(&mut opening, a, b, a.duration_ms);
        if opening.in_fade_end_ms != p.in_fade_end_ms && opening.noise.is_none() { return 0.0; }
    }
    buried
}

/// A full-strength bass line can bury a closing refrain. Favor the
/// measured exit when a drop can land there, or when several bars
/// of instrumental intro give the old singer room to finish.
fn bars_under_drop(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let Some(swap) = p.bass_swap else { return 0.0 };
    if p.out_unsung_from_ms.is_some() || a.vocal_end_ms <= p.out_start_ms || a.exit_ms < a.vocal_end_ms {
        return 0.0;
    }
    let at = (swap.at_ms + swap.len_ms) as f64;
    let left = (a.vocal_end_ms as f64 - p.out_start_ms as f64 - p.out_heard_ms(at)) / bar_ms(a);
    if left <= 1.0 { return 0.0; }
    let hit = p.in_start_ms as f64 + p.in_song_ms(at);
    if b.vocal_end_ms > 0 {
        // A steady groove can sit under a few sung bars. Only defer
        // it if two full bars still fit and the last word is timed.
        // On a recorded fade the grid can end mid-phrase.
        if a.vocals.is_empty() || left <= 3.0 || b.intro_end_ms as f64 - hit < 2.0 * bar_ms(b)
            || sings_before(b, p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64)) {
            return 0.0;
        }
        let full = |t| moves::bar_at(&b.intro_bars, t).is_some_and(|x| x.level_db >= -1.0 && x.low_db >= -3.0);
        return if full(hit) && full(hit + bar_ms(b)) { (left - 3.0).min(5.0) } else { 0.0 };
    }
    if b.drop_ms <= p.in_start_ms || (hit - b.drop_ms as f64).abs() > 0.25 * bar_ms(b) { return 0.0; }
    let jump = b.intro_bars.windows(2).any(|w| {
        let hit = w[1];
        hit.start_ms.abs_diff(b.drop_ms) <= 500 && hit.level_db >= -1.0 && hit.low_db >= -3.0
            && hit.level_db - w[0].level_db > 7.5
    });
    if jump { (left - 1.0).min(5.0) } else { 0.0 }
}

/// What the old song still sings and plays past a mix on the beat laid out: its last line and its ending under the next song.
fn end_lines(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) {
    finish_line(p, a, b, room);
    play_out(p, a, Some(b), room, s);
    voice_faders(p, a, b, s);
}

/// What a mix costs to be heard, and what was heard.
#[derive(Default)]
struct Sound {
    cost: f64,
    heard: Option<ear::Heard>,
    /// [`ear::Ear::hole`].
    hole: f64,
    /// Seconds the beats are apart.
    apart: f64,
    story: f64,
}

/// What it costs a DJ's mix `p` of a window `dur` ms long, `cut` seconds of singing lost, to be heard as less than one:
/// the songs not side by side for as long as they could be, two voices at once, the old song run out or gone with its bass.
fn heard_cost((a, b): (&TrackAnalysis, &TrackAnalysis), window: &TransitionPlan, k: &Lock, dur: f64, cut: f64, s: &AutoMixSettings, story: Option<&story::Story>) -> Sound {
    let mut p = window.clone();
    // As it is played in the end, not as it was laid out.
    end_lines(&mut p, a, b, k.room, s);
    let unheard = finish_matched(&mut p, a, b, k.room, s, Known { beats: &k.beats, ear: k.ear.as_ref() });
    warp::settle(&mut p, a, b, drift_limit(s));
    let apart_s = warp::apart_s(&p, a, b);
    let apart = APART_COST * (apart_s - APART_FREE_S).max(0.0);
    let rises = RISES_COST * bridge::rises_db(&p, a, b);
    let separation = bridge::separation_cost(&p, a, b);
    let leaves = if cut > LINE_LOST_S { 0.0 } else { bridge::leaves_playing(&p, a, b).unwrap_or(1.0) };
    // Their parts, where they are known, say it better than their whole sound.
    let heard = k.ear.as_ref().map(|ear| ear.hear(&p));
    let hole = k.ear.as_ref().map_or(0.0, |ear| ear.hole(&p));
    let sound = match heard {
        Some(heard) => heard.cost() + HOLE_MATCHED_COST * (hole - HOLE_MATCHED_FREE).max(0.0),
        None => {
            let apart = (dur / 1000.0).min(TOGETHER_S) - bridge::together(&p, a, b).unwrap_or(0.0).min(TOGETHER_S);
            k.together_worth() * apart.max(0.0) + CLASH_COST * (bridge::voices_clash(&p, a, b) - CLASH_FREE_S).max(0.0)
        }
    };
    // A loop or a long fade under the outgoing singer can leave the
    // incoming bass cut for bars past its drop.
    let late = p.bass_swap.filter(|_| b.drop_ms > p.in_start_ms).map_or(0.0, |swap| {
        let masked = p.vocal_duck.is_some() && p.out_glide.is_some() && sings_before(b, b.drop_ms as f64)
            && p.in_start_ms as f64 + p.in_song_ms(p.in_fade_end_ms as f64) > b.drop_ms as f64;
        if p.out_loop.is_none() && !masked { return 0.0; }
        let at = p.in_start_ms as f64 + p.in_song_ms((swap.at_ms + swap.len_ms) as f64);
        ((at - b.drop_ms as f64) / bar_ms(b) - 1.0).clamp(0.0, 2.0)
    });
    let band = if s.filter_effects { bridge::late_band(&p, a, b) } else { 0.0 };
    let buried = if s.filter_effects {
        2.25 * buried_bars(&p, a, b) + 4.0 * bars_under_drop(&p, a, b)
    } else { 0.0 };
    let first_line = ear::first_line_cost(&p, a, b);
    let cost = sound + DROP_SKIP_COST * late + apart + rises + unheard_cost(unheard) + LEAVES_WORTH * (1.0 - leaves + band) + separation + buried + first_line;
    // Keep this in the window score when a second arrangement replaces
    // the ear estimate. The phrase veto still compares the original cues.
    let hidden = story.map_or(0.0, |story| {
        let lost = story.hidden_pickup(window, &p);
        if lost == 0.0 { return 0.0; }
        // A later opening-line repair in closed() can give the pickup
        // back. Check only the affected windows, without changing the mix.
        let Some(ear) = &k.ear else { return lost };
        bridge::finish_response(&mut p, a, b, k.room);
        let pickup = bridge::opening_line(&p, a, b, ear, drift_limit(s));
        lost.min(story.hidden_pickup(window, pickup.as_ref().unwrap_or(&p)))
    });
    Sound { cost: cost + hidden, heard, hole, apart: apart_s, story: 0.0 }
}

/// What each second is worth in which both songs are heard side by side ([`bridge::together`]), up to this many: that is
/// what makes it a mix. Less where their keys rub.
const TOGETHER_WORTH: [f64; 3] = [0.5, 0.5, 0.4];
const TOGETHER_S: f64 = 16.0;
/// What an old song taken out while it still plays is worth over one that runs out ([`bridge::leaves_playing`]), as long
/// as nothing it sings goes with it.
const LEAVES_WORTH: f64 = 2.5;
/// How long a DJ's mix is at best, seconds, and what each second off that costs: of five mixes made short and long by the
/// same planner the long one was liked better twice, and never less.
const LENGTH_S: (f64, f64) = (26.0, 40.0);
const LENGTH_COST: f64 = 0.5;
/// What each percent of a song hurrying and dragging under the other costs ([`warp::sway_pct`]), past what nobody hears:
/// of 21 mixes rated by ear only one of the thirteen whose tempo kept moving was liked, and seven of the eight steady ones.
const SWAY_COST: f64 = 3.0;
const SWAY_FREE_PCT: f64 = 2.0;
/// What each dB costs by which a mix gets louder than the old song was before the new one takes over ([`bridge::rises_db`]).
const RISES_COST: f64 = 1.0;
/// What each second costs in which the beats of the two songs are heard apart ([`warp::apart_s`]), past a loose one.
const APART_COST: f64 = 4.0;
const APART_FREE_S: f64 = 1.0;
/// What each second of two voices about as loud as each other costs ([`bridge::voices_clash`]), past the end of one line
/// over the start of the other.
const CLASH_COST: f64 = 3.0;
const CLASH_FREE_S: f64 = 1.5;
/// Whether the mixer can play the next song without its singer ([`Part::Voice`](crate::types::Part)).
pub(super) fn can_hold_singers() -> bool {
    #[cfg(any(test, feature = "voice-mute"))]
    return super::solo::ready();
    #[cfg(not(any(test, feature = "voice-mute")))]
    return false;
}
fn holds_singers(s: &AutoMixSettings) -> bool {
    s.filter_effects && can_hold_singers()
}
/// What each second of the next song's singing costs that is not heard for the old one.
const UNHEARD_COST: f64 = 1.0;
/// The share of [`BOTH_SUNG_COST`] a window is told by where one of the singers can wait: what that costs is known once
/// the mix is laid out.
const HELD_SUNG_SHARE: f64 = 0.15;
/// A line or two not heard under the last ones of the old song is not missed; from here on, seconds, a verse is.
const MISSED_S: f64 = 5.0;
const MISSED_COST: f64 = 2.0;
/// Seconds with little backing left under a held singer. Even a short
/// line leaves a hole when the voice carried the whole opening.
const HOLLOW_S: f64 = 2.0;
/// More of its singing than this lost, seconds, is a line cut off, not the end of its last word.
const LINE_LOST_S: f64 = 0.5;

/// What a mix over a sung coda ([`sung_coda`]) is worth among the windows'.
const SUNG_CODA_WORTH: f64 = 2.0;
/// Windows tried in turn when the best does not lock: many differ only in a loop or a bar of tail.
const WINDOWS_TRIED: usize = 60;
/// Per percent the incoming tempo strays to follow the beats one by one: a third of a bar of run-up per percent.
const WARP_COST_PER_PCT: f64 = 0.03;

/// Window `w` under `k`, finished: locked, met halfway when `k` says so.
fn finish_window(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, k: &Lock, w: &Window, short_cause: &str) -> Result<TransitionPlan, String> {
    let (pct, out_dur) = (k.pct, room.out_dur);
    let ending = Ending::of(a, out_dur);
    let left = ending.exit < ending.music_end && (w.out_at(w.swap) - ending.exit).abs() <= 0.5 * k.beat;
    let leaving = match (left, ending.breakdown) {
        (true, true) => "leaving on the closing breakdown",
        (true, false) => "leaving before the hidden track",
        _ => "",
    };
    let neutral = k.held_bars(w.dur) > k.max_bars as f64 + 0.3;
    let seam = w.out_loop().and_then(|l| moves::seam(&a.outro_bars, w.start + l.at_ms as f64, (l.ms as f64 / k.bar).round() as usize, k.bar));
    let looped = match (w.out_loop > 0.0, w.out_loop_rounds) {
        (false, _) => String::new(),
        (true, rounds) => format!("intro/outro remix{}{}", if rounds.is_some() { ", released" } else { "" }, seam.map_or(String::new(), |s| format!(", seam {s:.2}"))),
    };
    let bits = [
        w.landing.words(),
        if w.double { "a double drop" } else { "" },
        if w.on_phrase { "on the outro phrase" } else if w.after_line { "after its last line" } else { "" },
        leaving,
        &looped,
        if neutral { "run-up without chords" } else { "" },
    ];
    let mut p = finish_beat_matched(a, b, s, k, w, short_cause, &bits)?;
    let cued = p.in_start_ms - b.silence_start_ms > MAX_SKIP_MS && cues_past(b, p.in_start_ms as f64);
    if !cued && sings_before(b, p.in_start_ms as f64) && p.in_start_ms > b.silence_start_ms {
        return Err("the beat lock cuts the first line".into());
    }
    if let Some(speeds) = k.split {
        if !meet_halfway(&mut p, a, b, k, speeds) {
            let max_pct = k.limit * 100.0;
            return Err(format!("tempo gap {pct:.1} % over the {max_pct:.1} % limit, and no room to meet it halfway"));
        }
        let swap = p.out_fade_start_ms as f64;
        match warp::check(&p, &k.beats, swap) {
            Ok(false) if k.must_lock && !before_beats(k, w) => return Err(UNCHECKED.into()),
            Ok(_) => {}
            Err(why) => {
                warp::follow_met(&mut p, b, &k.beats, swap, drift_limit(s)).map_err(|_| why)?;
                p.reason += ", locked beat by beat";
            }
        }
    }
    // The window was measured at the outgoing tempo. A slower bend or
    // a shared tempo can make it too long. Try the next whole phrase
    // instead of squeezing the beats. The solo glide costs no overlap.
    if p.duration_ms - p.in_delay_ms > room.max_len {
        return Err("tempo change exceeds the overlap limit".into());
    }
    if let Some(pct) = stretched_singing(&p, a, room) {
        return Err(format!("its singing would be stretched {pct:.1} %"));
    }
    if w.landing == Landing::Drop && !w.double && !w.runup_sung && s.style == MixStyle::Dj && s.filter_effects {
        moves::roll(&mut p, a, b, k.beat, s.previous == Some(TransitionKind::BeatMatched));
    }
    // A DJ leaves the old song on without its bass for a while: gone at once, the new one was only cut to.
    if k.profile.layers {
        ease_back(&mut p, b);
    }
    if k.profile.layers && p.roll.is_none_or(|r| r.incoming) && p.brake.is_none() {
        // Over a bar at least, or it is cut off.
        let len = (p.out_fade_end_ms - p.out_fade_start_ms).max(0) as f64;
        p.out_fade_start_ms += (len * OLD_STAYS).min(len - DJ_FALL_BARS * k.bar).max(0.0) as i64;
        // Its last line at full level to the last word.
        let sung = p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64).round() as i64 + LAST_WORD_MS;
        if a.vocal_end_ms > 0 && sings_after(a, p.out_start_ms as f64 + p.out_heard_ms(p.out_fade_start_ms as f64)) {
            p.out_fade_start_ms = sung.min(p.out_fade_end_ms - MIN_FADE_MS).max(p.out_fade_start_ms);
        }
    }
    Ok(p)
}

const UNCHECKED: &str = "the beats it is gridded by could not be checked";

/// Whether `w` is over before the incoming beats start: there are none to check it by.
fn before_beats(k: &Lock, w: &Window) -> bool {
    k.back && k.beats.inc.first().is_some_and(|x| (w.in_start + w.swap * k.ratio) <= x.at_ms as f64 + 2.0 * k.bar * k.ratio)
}

/// The most two tempos are moved together, percent: each by about half, which listeners take as comfortable up to
/// about 10 % a song (Ishizaki et al. 2009).
const SPLIT_MAX_PCT: f64 = 22.0;
const FAR_TEMPO_BARS: f64 = 4.0;
/// Per percent of a tempo gap past the most either song is moved alone.
const FAR_TEMPO_COST: f64 = 0.06;

/// A tempo gap past the limit met halfway (Ishizaki et al. 2009): before the mix the outgoing song alone glides, no
/// faster than [`moves::RAMP_PCT_PER_BAR`], to the tempo between the two, and the incoming one comes in there, so
/// each stays within its limit; after it the incoming one eases back. `p` was laid out with the
/// outgoing song at its own tempo, the incoming one stretched to it; its times become those of the glide and the
/// slower or faster bars after it. False when there is no room before the mix, or a loop would play through it.
fn meet_halfway(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, k: &Lock, speeds: (f64, f64)) -> bool {
    // A DJ's as gently as the bars before it allow, without starting ahead of what is measured of the ending.
    let met = if k.profile.layers {
        let [gentle @ .., steepest] = DJ_RIDE_PCT;
        gentle.into_iter().any(|rate| {
            let mut ridden = p.clone();
            let fits = glide_ahead(&mut ridden, a, b, k, speeds, rate) && bridge::measured_from(a, ridden.out_start_ms);
            if fits {
                *p = ridden;
            }
            fits
        }) || glide_ahead(p, a, b, k, speeds, steepest)
    } else {
        glide_ahead(p, a, b, k, speeds, moves::RAMP_PCT_PER_BAR)
    };
    if met {
        p.reason += &format!(", meeting halfway at {:.1} BPM", k.bpm_a * speeds.0);
    }
    met
}

/// The next song's way back to its own tempo once it plays alone, slow enough that nobody hears it turn.
fn ease_back(p: &mut TransitionPlan, b: &TrackAnalysis) {
    let speed = p.in_rates.iter().rev().find(|r| r.speed != 1.0).map_or(p.tempo_ratio, |r| r.speed);
    let bars = easing_bars(speed);
    if p.tempo_ramp_ms > 0 {
        return_to_tempo(p, b, bars);
    }
    if let [.., from, back] = p.in_rates.as_mut_slice() {
        back.at_ms = from.at_ms + bars * bar_ms(b);
    }
}

fn easing_bars(speed: f64) -> f64 {
    ((speed - 1.0).abs() * 100.0 / EASED_PCT_PER_BAR).max(EASED_LEAST_BARS)
}

fn return_to_tempo(p: &mut TransitionPlan, b: &TrackAnalysis, bars: f64) {
    p.tempo_ramp_beats = (bars * f64::from(bar_beats(b) as i32)).ceil() as i32;
    p.tempo_ramp_ms = (bars * bar_ms(b)).round() as i64;
}

/// Percent a bar of it, over four bars at least.
const EASED_PCT_PER_BAR: f64 = 1.0;
const EASED_LEAST_BARS: f64 = 4.0;

/// Percent a bar a DJ rides the old song to the tempo the two meet at, the gentlest first.
const DJ_RIDE_PCT: [f64; 4] = [0.8, 1.5, 2.5, 4.0];

/// The outgoing song glides alone to `to_a` of its tempo before the mix, by `rate` percent a bar at most, and the
/// incoming one comes in at `to_b` of its own.
fn glide_ahead(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, k: &Lock, (to_a, to_b): (f64, f64), rate: f64) -> bool {
    if p.out_loop.is_some() {
        return false;
    }
    let bars = ((to_a - 1.0).abs() * 100.0 / rate).ceil().max(2.0);
    let song = bars * k.bar;
    let glide = song * 2.0 / (1.0 + to_a);
    let start = p.out_start_ms as f64 - song;
    // A glide holds the entire run-up. Leave sound to play while it
    // buffers, and do not stretch a fade into several bars of dead air.
    if start < (a.silence_start_ms + MIN_FADE_MS) as f64 || bridge::fades_away(a, start as i64, p.out_start_ms) {
        return false;
    }
    let at = |ms: &mut i64| *ms = (glide + *ms as f64 / to_a).round() as i64;
    let len = |ms: &mut i64| *ms = (*ms as f64 / to_a).round() as i64;
    for ms in [&mut p.out_fade_start_ms, &mut p.out_fade_end_ms, &mut p.in_fade_start_ms, &mut p.in_fade_end_ms, &mut p.duration_ms] {
        at(ms);
    }
    if let Some(sw) = p.bass_swap.as_mut() {
        at(&mut sw.at_ms);
        len(&mut sw.len_ms);
    }
    if let Some(h) = p.highs_in.as_mut() {
        at(&mut h.at_ms);
        len(&mut h.len_ms);
    }
    if let Some(d) = p.held_back.as_mut() {
        if d.from_ms > 0 { at(&mut d.from_ms); }
        at(&mut d.at_ms);
    }
    for sw in [p.low_pass.as_mut(), p.high_pass.as_mut(), p.in_low_pass.as_mut(), p.in_high_pass.as_mut()].into_iter().flatten() {
        at(&mut sw.start_ms);
        at(&mut sw.end_ms);
    }
    for w in [p.out_eq.as_mut(), p.in_eq.as_mut()].into_iter().flatten().flat_map(DeckEq::windows_mut).chain(p.noise.as_mut().map(|n| &mut n.window)) {
        at(&mut w.start_ms);
        at(&mut w.end_ms);
    }
    if let Some(d) = p.vocal_duck.as_mut() {
        at(&mut d.until_ms);
        len(&mut d.release_ms);
    }
    if let Some(l) = p.in_loop.as_mut() {
        len(&mut l.ms);
    }
    p.out_start_ms = start.round() as i64;
    p.in_delay_ms = glide.round() as i64;
    p.out_glide = Some(Glide { window: crate::types::Window { start_ms: 0, end_ms: p.in_delay_ms }, to: to_a });
    (p.tempo_ratio, p.bend) = (to_b, None);
    let beats = ((to_b - 1.0).abs() * 100.0 / moves::EASE_PCT_PER_BEAT).ceil();
    (p.tempo_ramp_beats, p.tempo_ramp_ms) = (beats as i32, (beats * 60_000.0 / b.bpm).round() as i64);
    true
}

/// How long the bass takes to change hands: a sixteenth as the drop hits, which brings its own; elsewhere the two
/// basses blend over the profile's bars, the longer the better their keys go together.
fn swap_len(k: &Lock, landing: Landing) -> f64 {
    match landing {
        Landing::Drop if k.profile.quick_drop_swap => (k.beat / 4.0).clamp(40.0, 150.0),
        // Its bass comes with the landing: taken from the old song any sooner, nobody has it.
        Landing::IntroEnd | Landing::Full if k.profile.layers => k.beat,
        _ => k.bar,
    }
}

/// The most a song is sped up or slowed down while it sings, percent: more is heard as the voice itself changing.
const SUNG_STRETCH_PCT: f64 = 8.5;

/// How far `p` moves the outgoing song off its own tempo while it sings, percent, when that is over
/// [`SUNG_STRETCH_PCT`]: through its glide to the meeting tempo or its bend to the incoming one. The voice in front
/// is heard changing; the incoming song, under the mix and easing back after it, is not.
fn stretched_singing(p: &TransitionPlan, a: &TrackAnalysis, room: Room) -> Option<f64> {
    let pct = |speed: f64| (speed - 1.0).abs() * 100.0;
    let out_from = |wall: i64| p.out_start_ms as f64 + p.out_heard_ms(wall as f64);
    let stretched = [
        p.out_glide.filter(|g| sings_after(a, out_from(g.window.start_ms))).map(|g| pct(g.to)),
        p.bend.filter(|bd| sings_after(a, out_from(bd.start_ms))).map(|_| pct(1.0 / p.tempo_ratio)),
    ];
    stretched.into_iter().flatten().filter(|x| *x > if room.loose { LOOSE_STRETCH_PCT } else { SUNG_STRETCH_PCT }).reduce(f64::max)
}

fn finish_beat_matched(a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings, k: &Lock, w: &Window, short_cause: &str, notes: &[&str]) -> Result<TransitionPlan, String> {
    let room = k.room;
    let dur_ms = w.dur.round() as i64;
    let met = (w.swap.round() as i64).clamp(0, dur_ms);
    // Straight in on a quiet opening there is nothing yet to hand over to: the old song keeps its body until the new one
    // has one, or for most of the mix.
    let bars = (w.dur / k.bar).round();
    let quiet = |i: f64| moves::bar_at(&b.intro_bars, w.in_start + (i + 0.5) * k.bar * k.ratio).is_none_or(|x| x.level_db <= -QUIET_START_DB);
    let eased = k.profile.layers && w.runup_bars == 0 && bars >= FAR_TEMPO_BARS && w.out_loop == 0.0 && !b.intro_bars.is_empty();
    let swap = if eased && quiet(0.0) && quiet(1.0) {
        let fills = (2..=bars as i64).map(|i| i as f64).find(|&i| !quiet(i)).unwrap_or((0.75 * bars).floor());
        (met + (fills * k.bar).round() as i64).min(dur_ms - k.beat.round() as i64)
    } else if eased {
        // Loud from its first beat it still comes in under the old one: both at once is a flip, not a mix.
        met + ((0.5 * bars).floor() * k.bar).round() as i64
    } else {
        met
    };
    let beat_ms = k.beat.round() as i64;
    let mut p = blank(TransitionKind::BeatMatched, w.start.round() as i64, w.in_start.round().max(0.0) as i64, dur_ms, String::new());
    set_matched_tempo(&mut p, k, s);
    p.fade_curve = FadeCurve::SineSquared;
    // Incoming: over an instrumental run-up a DJ has its fader up within a bar and lets the EQ bring it in; a sung
    // run-up, and the short blend, rise over it. Without a run-up, over its first bar. Outgoing falls over the tail after the
    // swap.
    let bar_len = k.bar.round() as i64;
    let rise = if k.profile.layers { (swap / 4).clamp(bar_len.min(swap), DJ_RISE_BARS * bar_len) } else { swap };
    (p.in_fade_start_ms, p.in_fade_end_ms) = (0, if swap > 0 { rise.max(1) } else { bar_len.min(dur_ms / 2).max(1) });
    (p.out_fade_start_ms, p.out_fade_end_ms) = (swap.min(dur_ms - 1).max(0), dur_ms);
    if s.bass_swap {
        let len = swap_len(k, w.landing).round() as i64;
        let len = if w.runup_bars == 0 && met > 0 { len.min(met) } else { len };
        p.bass_swap = Some(BassSwap { at_ms: (swap - len).max(0), len_ms: len, cut_hz: BASS_CUT_HZ });
    }
    // Same key: no filter. Neighbours: soft low-pass. Distance 2: high-pass "filter open". Else: low-pass after
    // the swap.
    if s.filter_effects {
        match k.dist {
            Some(0) => {}
            Some(1) => {
                p.low_pass = Some(low_pass(((swap + dur_ms) / 2).max(swap), dur_ms, SWEEP_TO_HZ_SOFT));
            }
            Some(2) if !k.profile.layers => {
                // Over the last bars before the swap: longer, and the mix has no body for as long.
                let end_ms = swap.max(beat_ms * 4).min(dur_ms);
                p.high_pass = Some(Sweep { start_ms: (end_ms - (OPEN_BARS * k.bar).round() as i64).max(0), end_ms, from_hz: 40.0, to_hz: 1_200.0 });
            }
            _ => {
                p.low_pass = Some(low_pass(swap, dur_ms, SWEEP_TO_HZ_MATCHED));
            }
        }
    }
    // Two singers: duck the incoming voice band until the swap, then thin the outgoing voice with a high-pass.
    let mut apart = false;
    if k.separate {
        if swap > 0 && w.runup_sung && sings_after(a, w.start) {
            // Sung only from a pickup into the landing, the rest of the run-up is played: its mids are let down as such.
            let pickup = b.vocals.is_empty() && w.swap - w.voice_at <= PICKUP_MS;
            p.vocal_duck = Some(VocalDuck { until_ms: swap, release_ms: beat_ms.max(VOCAL_RELEASE_MS).min(swap), db: if pickup { MIDS_DOWN_DB } else if k.profile.layers { SECOND_VOICE_DB } else { VOCAL_DUCK_DB }, hz: VOCAL_DUCK_HZ });
            apart = true;
        }
        if w.after_sung && sings_after(a, w.out_at(w.swap)) && dur_ms - swap >= beat_ms {
            // A DJ lets the old singer finish: turned down on the swap with its bass, it is only cut off.
            if !k.profile.layers {
                p.high_pass = Some(Sweep { start_ms: swap, end_ms: dur_ms, from_hz: VOCAL_HP_FROM_HZ, to_hz: VOCAL_HP_TO_HZ });
                apart = true;
            }
        }
    }
    // The build into the drop: the outgoing song thins out over the bars before it.
    // Not over a voice: it would thin the singer.
    let builds = s.filter_effects && k.profile.riser && p.high_pass.is_none() && matches!(w.landing, Landing::Drop | Landing::IntroEnd) && w.runup_bars >= 2 * RISER_BARS;
    let before = |bars: i64| swap - (bars as f64 * k.bar).round() as i64;
    let riser_bars = ((RISER_MS / k.bar).round() as i64).clamp(1, (w.runup_bars / 2).max(1));
    // After its last word where that leaves a bar or more of them.
    let after_words = (1..riser_bars).rev().find(|&n| k.profile.layers && !sings_after(a, w.out_at(before(n) as f64)));
    let riser_bars = if sings_after(a, w.out_at(before(riser_bars) as f64)) { after_words.unwrap_or(riser_bars) } else { riser_bars };
    let sung = sings_after(a, w.out_at(before(riser_bars) as f64));
    let riser = builds && !sung;
    if riser {
        p.high_pass = Some(Sweep { start_ms: before(riser_bars).max(0), end_ms: swap, from_hz: RISER_FROM_HZ, to_hz: RISER_TO_HZ });
    }
    p.out_loop = w.out_loop();
    p.in_loop = w.in_loop.map(|(l, n)| InLoop { ms: (l as f64 * k.bar).round() as i64, repeats: n as i32 });
    p.in_gain_db = loudness_trim(Some(a), Some(b), s);
    let loop_end = w.in_loop.map_or(0.0, |(l, n)| (l * (n + 1)) as f64 * k.bar);
    // Locked beat by beat where both ends' beats are known: the incoming tempo then follows them, and eases back to
    // its own after the mix, so it needs no bend.
    let locked = if k.split.is_some() { warp::Locked::Unchecked } else { warp::lock(&mut p, a, b, k, w.swap)? };
    // Met halfway, they are checked once the tempos are ([`finish_window`]).
    if k.must_lock && k.split.is_none() && locked == warp::Locked::Unchecked && !before_beats(k, w) {
        return Err(UNCHECKED.into());
    }
    let warped = locked == warp::Locked::Warped;
    // No bend that would stretch the outgoing voice past [`SUNG_STRETCH_PCT`]: the incoming song then eases back
    // after the mix instead, and the mix keeps its length.
    let bend_from = w.out_at(w.dur - (BEND_BARS * k.bar).min(w.dur - loop_end));
    let sung_bend = (1.0 / k.ratio - 1.0).abs() * 100.0 > SUNG_STRETCH_PCT && sings_after(a, bend_from);
    if k.profile.bend && k.split.is_none() && !warped && !sung_bend && (1.0 / k.ratio - 1.0).abs() <= k.limit + 1e-9 {
        // A big change within a few bars is heard as the song braking: ridden before the mix instead, where it can be.
        let steep = k.pct * k.bar > BEND_PCT_PER_BAR * (BEND_BARS * k.bar).min(w.dur - loop_end);
        let mut ridden = p.clone();
        if steep && glide_ahead(&mut ridden, a, b, k, (1.0 / k.ratio, 1.0), RIDE_PCT_PER_BAR)
            && warp::check(&ridden, &k.beats, ridden.out_fade_start_ms as f64).is_ok() && stretched_singing(&ridden, a, room).is_none() {
            p = ridden;
        } else {
            bend(&mut p, k, loop_end);
            if p.bend.is_some() {
                warp::check(&p, &k.beats, p.out_fade_start_ms as f64)?;
            }
        }
    }
    let mut bits: Vec<String> = notes.iter().filter(|n| !n.is_empty()).map(|n| n.to_string()).collect();
    if apart {
        bits.push(VOCALS_OVERLAP.to_string());
    }
    if riser && p.high_pass.is_some_and(|h| {
        let at = h.end_ms as f64;
        !arrival::bright_finish(&p, a, b, h.end_ms)
            && !moves::shared_groove(&p, a, b, at, k.beat / p.out_ratio_at(at))
    }) {
        // With the sweep, wherever locking the beats has moved it.
        p.noise = p.high_pass.map(|h| {
            let window = crate::types::Window { start_ms: h.start_ms, end_ms: h.end_ms };
            crate::types::NoiseSweep { window, from_hz: NOISE_FROM_HZ, to_hz: NOISE_TO_HZ, db: NOISE_DB }
        });
        bits.push("a riser into it".to_string());
    }
    if w.runup_bars > 0 && p.out_loop.is_none() {
        bits.push(format!("{}-bar run-up", w.runup_bars));
    }
    if let Some((l, n)) = w.in_loop {
        let seam = moves::seam(&b.intro_bars, w.in_start, l as usize, k.bar * k.ratio).map_or(String::new(), |s| format!(", seam {s:.2}"));
        bits.push(format!("its first {l} bars looped {n}x{seam}"));
    }
    if let Some(b) = p.bend {
        bits.push(format!("tempo bending over the last {:.0} bars", k.profile_bars(b)));
    }
    if p.out_glide.is_some() {
        bits.push("ridden to its tempo before it".to_string());
    }
    if !p.out_rates.is_empty() {
        bits.push("both on one beat clock".to_string());
    } else if warped {
        bits.push("locked beat by beat".to_string());
    }
    if k.far {
        bits.push(if k.profile.layers { KEYS_FAR.to_string() } else { format!("{KEYS_FAR}: quick") });
    } else if k.mild_clash {
        bits.push("keys clash: short".to_string());
    } else if k.dist == Some(2) {
        bits.push("keys stretch: filter-open".to_string());
    } else if !short_cause.is_empty() {
        bits.push(format!("short ({short_cause})"));
    } else if k.dist == Some(0) {
        bits.push("same key".to_string());
    } else if k.dist == Some(1) {
        bits.push("harmonic".to_string());
    }
    let bars = w.dur / k.bar;
    let bars = if (bars - bars.round()).abs() < 0.01 { format!("{:.0}", bars) } else { format!("{bars:.2}") };
    p.reason = format!(
        "beat-matched {bars} bars, {:.1} -> {:.1} BPM ({:+.1} %), {}",
        k.b_bpm,
        k.bpm_a,
        (k.ratio - 1.0) * 100.0,
        bits.join(", ")
    );
    Ok(p)
}

/// How much of the mix after the swap the old song stays up for, and how far a second voice is let down under the first:
/// both are to be heard.
const OLD_STAYS: f64 = 0.4;
/// Bars a DJ's next song comes up over at most, and the old one goes down over at least: nobody is to hear the moment
/// either does.
const DJ_RISE_BARS: i64 = 4;
const DJ_RISE_LEAST: f64 = 2.0;
const DJ_FALL_BARS: f64 = 4.0;
/// Bars more an old song with music left is let go over: both singing, and else.
const LET_GO_BARS: (f64, f64) = (2.0, 4.0);
/// How long after where its singing is heard to end a last word may ring, ms.
const LAST_WORD_MS: i64 = 400;
/// How far down it is by its last words where it sings to its last bar, dB.
const LAST_WORDS_DB: f32 = -7.0;
pub(super) const SECOND_VOICE_DB: f32 = -7.0;
/// How far down for good an ending has sunk, dB.
const SINKS_DB: f32 = 5.0;
/// An opening this far under its song has no body to hand over to, dB.
const QUIET_START_DB: f32 = 4.0;
/// How far before the file its first beat may be counted.
const FILE_EDGE_MS: f64 = 40.0;

/// Bars over which the outgoing song thins out where the two keys only just go together.
const OPEN_BARS: f64 = 4.0;

/// Bars of rising high-pass on the outgoing song before the incoming drop, more where they are short, and its sweep, Hz.
const RISER_BARS: i64 = 2;
const RISER_MS: f64 = 3_500.0;
const RISER_FROM_HZ: f32 = 40.0;
const RISER_TO_HZ: f32 = 300.0;
/// The noise that rises under a build, filling in where the song thins out: soft, and gone on the landing.
const NOISE_FROM_HZ: f32 = 500.0;
const NOISE_TO_HZ: f32 = 9_000.0;
const NOISE_DB: f32 = -18.0;
/// Bars of tempo glide at the end of a DJ mix, at most and at least.
const BEND_BARS: f64 = 8.0;
/// The most a bend inside the mix moves the outgoing tempo a bar, percent, where a glide before the mix can take its
/// place, and the gentler rate of that one.
const BEND_PCT_PER_BAR: f64 = 1.3;
const RIDE_PCT_PER_BAR: f64 = 1.0;
const BEND_MIN_BARS: f64 = 2.0;
/// Tempo gaps under this are left to the ramp after the mix, percent.
const BEND_MIN_PCT: f64 = 0.5;

impl Lock {
    /// A mix's bars as its length caps count them: with [`Profile::bar_tail`], the fade's first bar as a beat.
    fn held_bars(&self, dur: f64) -> f64 {
        let slack = if self.profile.bar_tail { self.bar - self.beat } else { 0.0 };
        (dur - slack) / self.bar
    }

    fn together_worth(&self) -> f64 {
        TOGETHER_WORTH[if self.far { 2 } else { usize::from(self.mild_clash) }]
    }

    /// A bend's length in outgoing bars, as it reads in the outgoing song.
    fn profile_bars(&self, b: Bend) -> f64 {
        let r = self.ratio;
        (b.end_ms - b.start_ms) as f64 * (r + 1.0) / (2.0 * r) / self.bar
    }
}

/// Moves the tempo change into the mix: over its last bars (after the incoming loop, from `from` ms) both decks
/// glide to the incoming tempo, so the incoming song is at its own once the mix is over. The plan's times, laid out
/// in the outgoing song's time, become wall-clock: from the bend's start the outgoing song plays at a changing
/// speed, so each later time is where that song time is reached.
fn bend(p: &mut TransitionPlan, k: &Lock, from: f64) {
    let dur = p.duration_ms as f64;
    let span = (BEND_BARS * k.bar).min(dur - from);
    let min_bars = if k.pct <= moves::RAMP_PCT_PER_BAR { 1.0 } else { BEND_MIN_BARS };
    if k.ratio == 1.0 || k.pct < BEND_MIN_PCT || span < min_bars * k.bar - 1.0 {
        return;
    }
    let (r, start) = (k.ratio, dur - span);
    // The outgoing speed goes 1 -> 1/r linearly over `len` wall ms, playing `span` of its song.
    let len = span * 2.0 * r / (r + 1.0);
    let c = 1.0 / r - 1.0;
    let wall = |song: f64| -> f64 {
        if song <= start {
            return song;
        }
        let x = (song - start).min(span);
        start + if c.abs() < 1e-12 { x } else { ((1.0 + 2.0 * c * x / len).sqrt() - 1.0) * len / c }
    };
    let at = |ms: i64| wall(ms as f64).round() as i64;
    for ms in [&mut p.out_fade_start_ms, &mut p.out_fade_end_ms, &mut p.in_fade_start_ms, &mut p.in_fade_end_ms] {
        *ms = at(*ms);
    }
    if let Some(sw) = p.bass_swap.as_mut() {
        let end = at(sw.at_ms + sw.len_ms);
        sw.at_ms = at(sw.at_ms);
        sw.len_ms = end - sw.at_ms;
    }
    if let Some(h) = p.highs_in.as_mut() {
        let end = at(h.at_ms + h.len_ms);
        h.at_ms = at(h.at_ms);
        h.len_ms = end - h.at_ms;
    }
    if let Some(d) = p.held_back.as_mut() {
        d.from_ms = at(d.from_ms);
        d.at_ms = at(d.at_ms);
    }
    for sw in [p.low_pass.as_mut(), p.high_pass.as_mut(), p.in_low_pass.as_mut(), p.in_high_pass.as_mut()].into_iter().flatten() {
        (sw.start_ms, sw.end_ms) = (at(sw.start_ms), at(sw.end_ms));
    }
    for w in [p.out_eq.as_mut(), p.in_eq.as_mut()].into_iter().flatten().flat_map(DeckEq::windows_mut).chain(p.noise.as_mut().map(|n| &mut n.window)) {
        (w.start_ms, w.end_ms) = (at(w.start_ms), at(w.end_ms));
    }
    if let Some(d) = p.vocal_duck.as_mut() {
        let until = at(d.until_ms);
        d.release_ms = until - at(d.until_ms - d.release_ms);
        d.until_ms = until;
    }
    p.duration_ms = (start + len).round() as i64;
    p.bend = Some(Bend { start_ms: start.round() as i64, end_ms: p.duration_ms });
    (p.tempo_ramp_beats, p.tempo_ramp_ms) = (0, 0);
}

/// A fade aligned to the one usable grid when the two could not be locked: an exit on outgoing downbeats, or an
/// entrance on an incoming downbeat. No tempo change.
fn one_grid(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, short: bool, why_not: &str) -> Option<TransitionPlan> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let tail = if why_not.is_empty() { String::new() } else { format!(" ({why_not})") };
    let ending = a.map(|x| Ending::of(x, out_dur));
    let end_a = ending.map_or(out_dur, |e| e.leave(0.0).round() as i64);
    // Gone by where the outgoing song turns quiet (its MixRamp end, `slack` after it), as an effect leaves: a fade
    // over a dying tail brings the next song up from near silence.
    let leave_by = |slack: f64| a.filter(|x| x.mixramp_end_ms > x.silence_start_ms).map_or(end_a, |x| {
        let end = ((x.mixramp_end_ms as f64 + slack).round() as i64).min(end_a);
        end.max(fading_release(x, out_dur))
    });
    let skipped = |heard_end: i64| ending.map_or((out_dur - heard_end) as f64, |e| e.skipped(heard_end as f64));
    // The profile's fade lengths, the one fewer voices sing over the other in first.
    let out_bars = profile(s.style).fade_bars[short as usize];
    let fade = |start: i64, in_start: i64, dur: i64, reason: String| {
        let mut p = blank(TransitionKind::MixRampFade, start, in_start, dur, String::new());
        apply_fade_filter(&mut p, a, b, s, dur);
        p.in_gain_db = loudness_trim(a, b, s);
        p.reason = reason;
        p
    };
    // Holding the fader cannot rescue a word beyond the transition limit.
    // Leave the grid if no downbeat allows the line to finish.
    let through_line = a.map_or(0, |a| match through_line(a) {
        0 => 0,
        t => (t + MIN_FADE_MS).min(music_end(a, out_dur)),
    });
    let quietest = |fades: Vec<TransitionPlan>| fades.into_iter().filter(|p| p.out_start_ms + max_len >= through_line).min_by_key(|p| over_voices(a, b, p));
    if let Some(g) = a.filter(|x| grid_ok(x)) {
        let beat = 60_000.0 / g.bpm;
        let bpb = bar_beats(g);
        let in_start = moves::music_start(b, in_dur);
        let bars_out = Bars::leaving(g, beat);
        let downbeat = |t: f64| bars_out.before(t).round() as i64;
        // At the end, or on the bar the outgoing singing ends on, over the instrumental bars after it (a closing
        // breakdown's too).
        let after_line = (g.vocal_end_ms > 0).then(|| downbeat(g.vocal_end_ms as f64 + 0.5 * beat));
        let end = leave_by(beat);
        let through = ending.map_or(out_dur, |e| if e.breakdown { e.music_end } else { e.exit }.round() as i64).min(end);
        let mut fades = Vec::new();
        for bars in out_bars {
            let dur = (*bars as f64 * bpb as f64 * beat).round() as i64;
            if dur > max_len || dur < MIN_FADE_MS {
                continue;
            }
            for (start, until, at) in [(downbeat(end as f64 - dur as f64), end, ""), (after_line.unwrap_or(-1), through, ", after its last line")] {
                if start < g.silence_start_ms || start + dur > until || skipped(start + dur) > MAX_SKIP_MS as f64 {
                    continue;
                }
                fades.push(fade(start, in_start, dur, format!("downbeat-aligned fade, {bars} bars out{at}{tail}")));
            }
        }
        if let Some(p) = quietest(fades) {
            return Some(p);
        }
    }
    // Else enter on the incoming song's first downbeat.
    if let Some(g) = b.filter(|x| grid_ok(x)) {
        let beat = 60_000.0 / g.bpm;
        let bpb = bar_beats(g);
        let in_start = Bars::entering(g, beat).from(g.silence_start_ms as f64).round().max(0.0) as i64;
        if in_start - g.silence_start_ms > MAX_SKIP_MS || sings_before(g, in_start as f64) {
            return None;
        }
        let mut fades = Vec::new();
        for bars in out_bars {
            let dur = (*bars as f64 * bpb as f64 * beat).round() as i64;
            if dur > max_len || dur < MIN_FADE_MS || dur > in_dur - in_start {
                continue;
            }
            let start = leave_by(0.0) - dur;
            if start < 0 || skipped(start + dur) > MAX_SKIP_MS as f64 {
                continue;
            }
            fades.push(fade(start, in_start, dur, format!("downbeat-aligned fade, {bars} bars in{tail}")));
        }
        return quietest(fades);
    }
    None
}

/// How many of a fade's songs sing over the other (the outgoing one into the fade's second half, the incoming one
/// before it ends), and for how long: a voice that cannot be kept apart is kept short.
fn over_voices(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, p: &TransitionPlan) -> (u8, i64) {
    let out = a.is_some_and(|a| sings_after(a, (p.out_start_ms + p.duration_ms / 2) as f64));
    let inc = b.is_some_and(|b| sings_before(b, (p.in_start_ms + p.duration_ms) as f64));
    let n = out as u8 + inc as u8;
    (n, if n > 0 { p.duration_ms } else { 0 })
}

fn fading_release(a: &TrackAnalysis, duration: i64) -> i64 {
    if fading_vocal(a) { (a.vocal_end_ms + MIN_FADE_MS).min(music_end(a, duration)) } else { 0 }
}

fn mixramp(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, why_not: &str) -> TransitionPlan {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let end_a = a.map_or(out_dur, |a| {
        let end = Ending::of(a, out_dur).leave(0.0).round() as i64;
        end.max(fading_release(a, out_dur))
    });
    let in_start = moves::music_start(b, in_dur);
    // The outgoing quiet tail and the incoming quiet head (an exit before the end has no quiet tail).
    let tail = a.map(|a| if a.mixramp_end_ms > 0 && a.mixramp_end_ms <= end_a { end_a - a.mixramp_end_ms } else { 0 });
    let head = b.map(|b| if b.mixramp_start_ms > 0 { (b.mixramp_start_ms - in_start).max(0) } else { 0 });
    let mut dur = tail.unwrap_or(0) + head.unwrap_or(0);
    if tail.is_none() || head.is_none() {
        dur = dur.max(max_len.min(4000));
    }
    let dur = dur.max(MIN_MIXRAMP_MS).clamp(MIN_FADE_MS.min(max_len), max_len);
    let mut p = blank(TransitionKind::MixRampFade, end_a - dur, in_start, dur, String::new());
    // A quiet start rides its own ramp; a loud one comes in at once only over the outgoing song's quiet tail,
    // and over a loud ending fades in as that one fades out.
    p.in_fade_end_ms = match (head, tail) {
        (Some(h), _) if h > 0 => h.clamp(MIN_FADE_MS.min(dur), dur),
        (Some(_), Some(t)) if t > 0 => MIN_FADE_MS.min(dur),
        _ => dur,
    };
    apply_fade_filter(&mut p, a, b, s, dur);
    p.in_gain_db = loudness_trim(a, b, s);
    p.reason = format!("mixramp fade {:.1} s{}", dur as f64 / 1000.0, if why_not.is_empty() { String::new() } else { format!(" ({why_not})") });
    p
}

#[cfg(test)]
mod tests {
    #[test]
    fn texture_challenger_keeps_the_pickup_and_opening_words() {
        let mut p = blank(TransitionKind::BeatMatched, 60_000, 5_000, 16_000, String::new());
        p.in_delay_ms = 1_000;
        p.in_fade_start_ms = 3_000;
        assert!(!before_first_line(&p, 2_000));
        assert!(!before_first_line(&p, 10_000));
        assert!(before_first_line(&p, 11_000));
        p.tempo_ratio = 1.1;
        assert!(!before_first_line(&p, 11_000));
    }

    use super::*;
    use crate::automix::structure::camelot;
    use crate::types::{BarProfile, Edge, MixStyle};

    /// A 4-minute track, 4/4, grid from 120 ms, an 8-bar intro, a 16-bar outro and silence at both ends.
    fn track(bpm: f64) -> TrackAnalysis {
        let beat = 60_000.0 / bpm;
        TrackAnalysis {
            song_id: "t".into(),
            analysis_version: 1,
            duration_ms: 240_000,
            bpm,
            bpm_confidence: 0.9,
            beat_offset_ms: 120.0,
            stability: 0.9,
            downbeat_phase: 0,
            downbeat_confidence: 0.8,
            beats_per_bar: 4,
            lufs: -9.0,
            key: camelot(0, false),
            key_confidence: 0.8,
            silence_start_ms: 100,
            silence_end_ms: 238_500,
            mixramp_start_ms: 400,
            mixramp_end_ms: 236_000,
            intro_end_ms: (120.0 + 32.0 * beat) as i64,
            outro_start_ms: (120.0 + beat * 4.0 * (((238_500.0 - 120.0) / (4.0 * beat)).floor() - 16.0)) as i64,
            outro_centroid: 1200.0,
            intro_centroid: 1200.0,
            overview: Vec::new(),
            analysed_ms: 0,
            outro_bpm: bpm,
            outro_bpm_confidence: 0.9,
            outro_beat_offset_ms: 120.0,
            outro_stability: 0.9,
            outro_downbeat_phase: 0,
            intro_bpm: bpm,
            intro_bpm_confidence: 0.9,
            intro_beat_offset_ms: 120.0,
            intro_stability: 0.9,
            intro_downbeat_phase: 0,
            drop_ms: 0,
            drop_runup_tonal_db: 0.0,
            exit_ms: 0,
            gap_ms: 0,
            gap_end_ms: 0,
            stop_ms: 0,
            intro_beats_per_bar: 0,
            outro_beats_per_bar: 0,
            intro_grid_source: 0,
            outro_grid_source: 0,
            last_drop_ms: 0,
            vocal_start_ms: 0,
            vocal_end_ms: 0,
            vocals: Vec::new(),
            steady_intro_ms: 0,
            intro_grid_from_ms: 0,
            intro_grid_to_ms: 0,
            outro_grid_from_ms: 0,
            outro_grid_to_ms: 0,
            intro_bars: Vec::new(),
            outro_bars: Vec::new(),
            intro_beats: Vec::new(),
            outro_beats: Vec::new(),
            head: None,
            tail: None,
        }
    }

    /// At most `MAX_SKIP_MS` of either song's music goes unplayed (of the outgoing one, `DOUBLE_DROP_MAX_SKIP_MS`
    /// for a double drop).
    /// How far the outgoing song plays at its own level or fading, before an ending played out under the next one.
    fn locked_to(p: &TransitionPlan) -> f64 {
        p.out_start_ms as f64 + p.out_song_ms(if p.out_tail.is_some() { p.out_fade_end_ms } else { p.duration_ms } as f64)
    }

    #[test]
    fn a_short_blend_can_still_cover_a_whole_line() {
        let cost = |blend_s, drive, pressure| masking_cost(1.0, ear::Heard { blend_s, drive, ..Default::default() }, pressure);
        assert!(cost(4.0, 0.2, 1.0) > cost(4.0, 0.9, 1.0));
        assert_eq!(cost(4.0, 1.0, 1.0), 0.0);
        assert_eq!(cost(8.0, 1.0, 1.0), 0.4);
        assert_eq!(cost(8.0, 0.2, 0.0), 0.0);
    }

    #[test]
    fn shuffle_checks_each_forced_match_once() {
        let (a, s) = (track(108.0), dj());
        let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
        for b in [track(90.0), track(120.0)] {
            let room = Room::new(Some(&a), Some(&b), 240_000, 240_000, &s);
            let mut alternatives = Alternatives::new(&a, &b, room, Search::Shuffle);
            let (m, _) = arrange(Some(&a), Some(&b), room.out_dur, room.in_dur, &s);
            // Judge this two-deck bend as the fallback match. Even a
            // rejected natural handoff must count against this song only.
            let checked = audition::density::compare(&m, &mut alternatives, &s, true);
            assert!(alternatives.try_mix(&natural).is_none());
            let mut playback = Alternatives::new(&a, &b, room, Search::Playback);
            let expected = audition::density::compare(&m, &mut playback, &s, true);
            assert_eq!(checked.map(|p| p.0), expected.map(|p| p.0));
            assert!(playback.try_mix(&natural).is_some());
        }
    }

    /// A shuffled queue chooses among a DJ's mixes by what listeners say of such mixes, and among smooth ones by score.
    #[test]
    fn a_dj_likes_a_mix_at_one_tempo_better_than_a_bent_one() {
        let of = |out: f64, inc: f64, s: &AutoMixSettings| worth(&track(out), &track(inc), 240_000, 240_000, s);
        let (even, down, up) = (of(124.0, 124.0, &dj()).unwrap(), of(124.0, 112.0, &dj()).unwrap(), of(112.0, 124.0, &dj()).unwrap());
        assert!(even > down + 0.2 && even > up + 0.2, "{even} {down} {up}");
        assert!((0.0..=3.0).contains(&even), "about a rating: {even}");
        assert!(of(124.0, 124.0, &AutoMixSettings::default()) > Some(3.0) && of(124.0, 102.0, &AutoMixSettings::default()).is_none());
    }

    /// How many times a plan's outgoing loop slice is heard up to its bass swap (a beat-matched mix's swap without
    /// one), counting the one under way.
    fn plays_to_swap(p: &TransitionPlan) -> f64 {
        let l = p.out_loop.expect(&p.reason);
        let swap = p.bass_swap.map_or(swap_at(p) as f64, |s| s.at_ms as f64);
        (p.out_song_ms(swap) - l.at_ms as f64) / l.ms as f64
    }

    fn check_skip(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) {
        let bass = p.kind == TransitionKind::FilterRide && (bridge::bass_cue(b, p.duration_ms) == Some(p.in_start_ms)
            || p.takeover_ms.is_some_and(|at| (1..=1250).contains(&(p.duration_ms - at)) && bridge::bass_cue(b, at) == Some(p.in_start_ms)));
        assert!(p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS || cues_past(b, p.in_start_ms as f64) || bass, "{p:?}");
        let heard_end = p.out_start_ms as f64 + p.out_held_ms();
        let cap = if p.reason.contains("double drop") { DOUBLE_DROP_MAX_SKIP_MS } else { MAX_SKIP_MS };
        assert!(Ending::of(a, out_dur).skipped(heard_end) <= cap as f64, "{p:?}");
        assert!(p.out_start_ms >= 0 && p.duration_ms >= 0 && heard_end <= out_dur as f64 + 1.0, "{p:?}");
    }

    fn dj() -> AutoMixSettings {
        let style = MixStyle::Dj;
        AutoMixSettings { max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), style, ..Default::default() }
    }

    #[test]
    fn carry_the_last_song_over_an_opening_heard_only_in_the_sub_bass() {
        let mut a = track(120.0);
        a.stop_ms = 237_000;
        a.mixramp_end_ms = a.stop_ms;
        a.vocal_end_ms = 235_500;
        a.tail = Some(Edge { parts: vec![160; 4 * Edge::LEVELS], ..Edge::default() });
        let last = (a.stop_ms - (a.duration_ms - 60_000)) / Edge::LEVEL_MS;
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..][last as usize - 10..last as usize].fill(32);
        let mut b = track(94.0);
        b.vocal_start_ms = 87_000;
        b.vocal_end_ms = 224_000;
        b.head = Some(Edge {
            levels: vec![20; Edge::LEVELS],
            bass_percent: vec![98; Edge::LEVELS],
            mids: vec![62; Edge::LEVELS],
            highs: vec![90; Edge::LEVELS],
            parts: vec![160; 4 * Edge::LEVELS],
            ..Edge::default()
        });
        let play = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), a.duration_ms, b.duration_ms, s);
        let p = play(&b, &dj());
        assert_eq!(p.kind, TransitionKind::FilterRide);
        assert_eq!(p.in_start_ms + p.duration_ms, b.vocal_start_ms);
        assert_eq!(p.duration_ms, 40_000);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.stop_ms);
        assert_eq!(p.duration_ms - p.out_fade_end_ms, 1000);
        assert!(p.out_start_ms + p.out_fade_start_ms >= a.stop_ms - 500, "the voice continues to the stop");
        assert!(p.out_fade_end_ms - p.out_fade_start_ms >= MIN_FADE_MS);
        assert_eq!(p.takeover_ms, Some(p.out_fade_end_ms));
        let swap = p.bass_swap.unwrap();
        assert!(swap.at_ms + swap.len_ms <= p.out_fade_end_ms && swap.at_ms > p.in_fade_end_ms);
        assert_eq!(p.tempo_ratio, 1.0);
        check_skip(&p, &a, &b, a.duration_ms);
        // The last timed syllable can end a fraction of a beat before
        // the singer actually lets go.
        let mut timed = a.clone();
        timed.vocal_end_ms = timed.stop_ms - 450;
        timed.vocals.push(crate::types::VocalSpan { start_ms: timed.stop_ms - 2_000, end_ms: timed.vocal_end_ms });
        let p = plan(Some(&timed), Some(&b), timed.duration_ms, b.duration_ms, &dj());
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, timed.stop_ms);
        assert!(p.out_fade_end_ms - p.out_fade_start_ms <= 500);
        for s in [
            AutoMixSettings { style: MixStyle::ShortBlend, ..dj() },
            AutoMixSettings { filter_effects: false, ..dj() },
            AutoMixSettings { bass_swap: false, ..dj() },
            AutoMixSettings { max_transition_s: 20.0, ..dj() },
            AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..dj() },
            AutoMixSettings { gapless: true, ..dj() },
        ] {
            assert!(play(&b, &s).in_start_ms <= b.silence_start_ms + MAX_SKIP_MS);
        }
        let ordinary = |b: &TrackAnalysis| assert!(play(b, &dj()).in_start_ms <= b.silence_start_ms + MAX_SKIP_MS);
        for change in [
            |h: &mut Edge| h.highs[73] = 36,
            |h: &mut Edge| h.mids[45] = 25,
            |h: &mut Edge| h.bass_percent[50] = 75,
            |h: &mut Edge| h.bass_percent[70] = u8::MAX,
            |h: &mut Edge| h.parts[3 * Edge::LEVELS + 60..][..3].fill(32),
            |h: &mut Edge| h.mids.clear(),
            |h: &mut Edge| h.levels.fill(160),
        ] {
            let mut other = b.clone();
            change(other.head.as_mut().unwrap());
            ordinary(&other);
        }
        ordinary(&TrackAnalysis { duration_ms: 168_000, ..b.clone() });
        ordinary(&TrackAnalysis { vocal_start_ms: 100_001, ..b.clone() });
        ordinary(&TrackAnalysis { silence_end_ms: 86_000, ..b.clone() });
        ordinary(&TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..b.clone() });
        ordinary(&TrackAnalysis { drop_ms: 26_000, ..b });
    }

    /// No mix on the beat to be had: what a DJ makes of two songs then.
    fn dj_unmatched() -> AutoMixSettings {
        AutoMixSettings { beat_match: false, ..dj() }
    }

    /// Held to a tighter tempo, so that two far ones are not brought together ([`crosses_tempos`]).
    fn dj_apart() -> AutoMixSettings {
        AutoMixSettings { max_tempo_change_pct: 9.99, ..dj() }
    }

    const FOUR_MINUTES: Room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: true, line: None, over: None };

    /// One move on its own, whichever would win: two songs of four minutes that share no beat.
    fn unmatched<'a>(a: &'a TrackAnalysis, b: &'a TrackAnalysis, s: &'a AutoMixSettings) -> Pair<'a> {
        Pair { a, b: Some(b), room: FOUR_MINUTES, s, why_not: "" }
    }

    /// Where `t` of the next song is heard in the old one, ms.
    fn hits_at(p: &TransitionPlan, t: i64) -> i64 {
        p.out_start_ms + p.in_delay_ms + t - p.in_start_ms
    }

    fn switched(a: &TrackAnalysis, b: &TrackAnalysis) -> TransitionPlan {
        clean_switch(&unmatched(a, b, &dj()), ear::Ear::of(a, b).as_ref(), |_| true).expect("a loud song can be switched to").plan
    }

    /// The incoming song's `t` reaches the outgoing song's bass swap, and that is on an outgoing downbeat.
    fn lands_on_swap(p: &TransitionPlan, a: &TrackAnalysis, t: i64) {
        let swap = swap_at(p) as f64;
        let heard = p.in_start_ms as f64 + p.in_song_ms(swap);
        assert!((heard - t as f64).abs() < 15.0, "{t} of the incoming song is at the swap {swap}, not {heard}: {}", p.reason);
        assert!(on_downbeat(a, p.out_start_ms as f64 + p.out_song_ms(swap)), "{}", p.reason);
    }

    fn swaps_on_both_downbeats(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
        let bass = p.bass_swap.expect("a beat-matched bass swap");
        let at = (bass.at_ms + bass.len_ms) as f64;
        let outgoing = p.out_start_ms as f64 + p.out_song_ms(at);
        let incoming = p.in_start_ms as f64 + p.in_song_ms(at);
        assert!(on_downbeat(a, outgoing), "outgoing swap at {outgoing} ms, {}", p.reason);
        assert!(on_downbeat(b, incoming), "incoming swap at {incoming} ms, {}", p.reason);
    }

    /// The old song goes on without its singer only where that is asked for, at hand and better, and the plan without it is
    /// the one made as if there were no such thing.
    #[test]
    fn a_plan_with_the_old_singer_gone_comes_beside_the_one_without() {
        use crate::transitions::{plans, plans_telling, Parting};
        let sung = |rest: std::ops::Range<usize>| {
            let parts = (0..4 * Edge::LEVELS).map(|i| if i >= 3 * Edge::LEVELS && rest.contains(&(i - 3 * Edge::LEVELS)) { 200 } else { 30 }).collect();
            Some(Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() })
        };
        let b = TrackAnalysis { head: sung(0..0), ..track(128.0) };
        let made = |a: &TrackAnalysis, s: &AutoMixSettings, parting| {
            // Told of, the plans are the same, and the offers are those of the first one.
            let mut told = Offers::default();
            let both = plans_telling(Some(a), Some(&b), 240_000, 240_000, s, parting, Some(&mut told));
            let chosen: Vec<_> = told.list.iter().filter(|o| o.chosen).map(|o| (o.kind, o.out_start_ms, o.in_start_ms, o.duration_ms)).collect();
            assert_eq!(chosen, [(both.0.kind, both.0.out_start_ms, both.0.in_start_ms, both.0.duration_ms)]);
            assert_eq!(both, plans(Some(a), Some(&b), 240_000, 240_000, s, parting));
            both
        };
        let (a, parted) = (60..280).step_by(10).find_map(|rest| {
            let a = TrackAnalysis { tail: sung(rest..rest + 10), ..track(128.0) };
            made(&a, &dj(), Parting::Open).1.map(|p| (a, *p))
        }).expect("a rest where the singers change places");
        let from = parted.out_unsung_from_ms.unwrap();
        assert!(from >= parted.out_start_ms && (from as f64) < parted.out_start_ms as f64 + parted.out_held_ms(), "{parted:?}");
        let today = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(today.out_unsung_from_ms, None);
        assert!(!today.reason.contains("voices kept apart") && !parted.reason.contains("voices kept apart"));
        assert_eq!(made(&a, &dj(), Parting::Open).0, today);
        assert_eq!(made(&a, &dj(), Parting::Ready), (parted.clone(), None));
        // The queue prices the mix it can play before the player has promised the ending.
        let s = dj();
        let fallback = planned(Some(&a), Some(&b), 240_000, 240_000, &s, Search::Playback, None);
        let trial = assess(&a, &b, 240_000, 240_000, &s);
        assert_eq!(trial.playback.unwrap().kind, today.kind);
        assert_eq!(trial.musical_fit, fallback.grade(&a, &b, &s));
        assert_eq!(made(&a, &s, Parting::Refused), (today, None));
        for s in [dj_unmatched(), AutoMixSettings { filter_effects: false, ..dj() }, AutoMixSettings::default()] {
            let (p, other) = made(&a, &s, Parting::Ready);
            assert!(p.out_unsung_from_ms.is_none() && other.is_none(), "{}", p.reason);
        }
    }

    #[test]
    fn dj_mixes_run_longer_and_loop_a_short_intro() {
        let beat = 60_000.0 / 128.0;
        // The drop eight bars in, the opening drums only.
        let b = TrackAnalysis { drop_ms: (120.0 + 32.0 * beat) as i64, drop_runup_tonal_db: -6.0, ..profiled(track(128.0), band) };
        let a = track(128.0);
        let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 12.0, ..Default::default() });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.duration_ms > smooth.duration_ms + 4 * 4 * beat as i64, "DJ {} against the short blend {}", p.reason, smooth.reason);
        let l = p.in_loop.expect(&p.reason);
        assert!(l.repeats >= 1 && (l.ms as f64 / (4.0 * beat)).round() as i64 % 4 == 0, "{l:?}: {}", p.reason);
        assert_eq!(p.in_start_ms, 120, "the loop is the opening from its first downbeat");
        lands_on_swap(&p, &a, b.drop_ms);
        check_skip(&p, &a, &b, 240_000);
        // A sung opening is not looped.
        let sung = TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..b.clone() };
        let p = plan(Some(&a), Some(&sung), 240_000, 240_000, &dj());
        assert_eq!(p.in_loop, None, "{}", p.reason);
        // The short blend never loops it.
        assert_eq!(smooth.in_loop, None, "{}", smooth.reason);
        // An opening that builds after a bar would drop back each time round: not looped.
        let building = TrackAnalysis { steady_intro_ms: (120.0 + 4.0 * beat) as i64, ..b.clone() };
        let p = plan(Some(&a), Some(&building), 240_000, 240_000, &dj());
        assert_eq!(p.in_loop, None, "{}", p.reason);
        // Nor one whose bars do not quite come round, the seam heard each time, or with a voice in them (a shout, a
        // backing "ooh"); bars that do still loop.
        let repeating = |r: f32, voice: f32| profiled(b.clone(), move |i| BarProfile { repeat1: Some(r), repeat4: Some(r), repeat8: Some(r), voice, ..band(i) });
        let p = plan(Some(&a), Some(&repeating(0.95, 0.0)), 240_000, 240_000, &dj());
        assert!(p.in_loop.is_some(), "{}", p.reason);
        for b in [repeating(0.77, 0.0), repeating(0.95, 0.15)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert_eq!(p.in_loop, None, "{}", p.reason);
        }
    }

    fn word_after_loop(after: i64) -> (TrackAnalysis, TransitionPlan) {
        let drop = 120 + 15_000;
        let intro_beats = (0..96).map(|i| crate::types::Beat {
            at_ms: 120 + (i as f64 * 60_000.0 / 128.0).round() as i64, downbeat: i % 4 == 0, sure: true,
        }).collect();
        let b = TrackAnalysis {
            drop_ms: drop, drop_runup_tonal_db: -6.0, intro_beats,
            vocal_start_ms: drop + after, vocal_end_ms: 200_000, ..profiled(track(128.0), band)
        };
        let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &dj());
        (b, p)
    }

    #[test]
    fn a_looped_opening_ends_before_the_first_word() {
        let (_, clear) = word_after_loop(30);
        assert_eq!(clear.in_loop, Some(InLoop { ms: 15_000, repeats: 1 }), "{}", clear.reason);
        for after in [0, 29] {
            let (b, p) = word_after_loop(after);
            assert_eq!(p.in_loop, Some(InLoop { ms: 7_500, repeats: 2 }), "{after}: {}", p.reason);
            let word = (b.vocal_start_ms - p.in_start_ms) as f64;
            assert!((p.wall_of_in_song(word) - (30_000 + after) as f64).abs() < 1.0, "{after}: {}", p.reason);
            assert_eq!(p.in_sample_ms(15_000.0), 0.0);
            assert_eq!(p.out_start_ms, clear.out_start_ms);
            assert_eq!(p.duration_ms, clear.duration_ms);
            assert_eq!(p.bass_swap, clear.bass_swap);
        }
    }

    #[test]
    fn an_opening_loop_cannot_rely_on_voice_removal_arriving_in_time() {
        use crate::types::{HeldBack, Part};
        let (mut b, clear) = word_after_loop(30);
        b.vocal_start_ms -= 125;
        b.vocal_end_ms = b.vocal_start_ms + 200;
        let adjusted = |mut p: TransitionPlan, b: &TrackAnalysis| {
            loop_before_voice(&mut p, b);
            p
        };
        for db in [-60.0, -12.0] {
            let held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 20_000, db });
            let p = TransitionPlan { held_back, ..clear.clone() };
            let q = adjusted(p.clone(), &b);
            assert_eq!(q.in_loop, Some(InLoop { ms: 7_500, repeats: 2 }));
            assert_eq!(TransitionPlan { in_loop: p.in_loop, reason: p.reason.clone(), ..q }, p);
        }
        let long = TransitionPlan { in_loop: Some(InLoop { ms: 15_000, repeats: 2 }), ..clear.clone() };
        assert_eq!(adjusted(long.clone(), &b), long, "four repeats would exceed the limit");
        let joined = TransitionPlan { in_loop: None, ..clear.clone() };
        assert_eq!(adjusted(joined.clone(), &b), joined);
        for other in [
            TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..b.clone() },
            TrackAnalysis { vocal_start_ms: 7_600, ..b.clone() },
            TrackAnalysis { intro_beats: vec![], ..b.clone() },
            TrackAnalysis { intro_bars: vec![], ..b.clone() },
            profiled(b.clone(), |i| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), ..band(i) }),
        ] {
            assert_eq!(adjusted(clear.clone(), &other), clear);
        }
        b.intro_beats[17].at_ms += 80;
        assert_eq!(adjusted(clear.clone(), &b), clear);
    }

    #[test]
    fn only_a_verified_instrumental_bar_can_cover_a_repeated_pickup() {
        use crate::types::{HeldBack, Part, VocalSpan};
        let (mut b, mut p) = word_after_loop(30);
        p.in_delay_ms = 250;
        p.duration_ms = 31_000;
        b.intro_bars[3].voice = 0.04;
        p.in_loop = Some(InLoop { ms: 7_500, repeats: 3 });
        b.vocal_start_ms = p.in_start_ms + 7_405;
        for repeats in [2, 3] {
            p.in_loop.as_mut().unwrap().repeats = repeats;
            for db in [None, Some(-60.0), Some(-12.0)] {
                p.held_back = db.map(|db| HeldBack { part: Part::Voice, from_ms: 0, at_ms: 20_000, db });
                let mut q = p.clone();
                loop_before_voice(&mut q, &b);
                assert_eq!(q.pickup_bar_ms(), Some(1_875));
                assert!(!q.sounds_same(&p));
                for pass in 0..=repeats {
                    let t = (250 + pass * 7_500 + 7_405) as f64;
                    assert_eq!(q.in_clock_ms(t), p.in_clock_ms(t));
                    assert_eq!(q.in_sample_ms(t), if pass == repeats { 7_405.0 } else { 5_530.0 });
                }
                assert_eq!(TransitionPlan { loop_pickup: None, reason: p.reason.clone(), ..q.clone() }, p);
                q.squeeze(8_000);
                assert_eq!((q.in_loop, q.loop_pickup), (None, None));
            }
        }
        let unchanged = |mut q: TransitionPlan, b: &TrackAnalysis| {
            let before = q.clone();
            loop_before_voice(&mut q, b);
            assert_eq!(q, before);
        };
        unchanged(TransitionPlan { in_loop: None, ..p.clone() }, &b);
        unchanged(TransitionPlan { in_loop: Some(InLoop { ms: 7_500, repeats: 4 }), ..p.clone() }, &b);
        for at in [0, 7_200, 7_530] {
            unchanged(p.clone(), &TrackAnalysis { vocal_start_ms: p.in_start_ms + at, ..b.clone() });
        }
        unchanged(p.clone(), &TrackAnalysis { vocals: vec![VocalSpan { start_ms: 5_740, end_ms: 5_800 }], ..b.clone() });
        for spoil in [
            (|b: &mut TrackAnalysis| b.intro_beats[15].at_ms += 25) as fn(&mut TrackAnalysis),
            |b| b.intro_beats[16].sure = false,
            |b| b.intro_beats.truncate(16),
            |b| b.intro_bars.truncate(3),
            |b| b.intro_bars[2].repeat1 = None,
            |b| b.intro_bars[2].voice = 0.1,
            |b| b.intro_bars[3].low_db = -6.0,
            |b| b.intro_bars[3].chord = 7,
            |b| b.intro_bars[3].voice = 0.0,
            |b| b.intro_bars[2].pulse = 0.6,
            |b| b.intro_bars[2].repeat1 = Some(f32::NAN),
            |b| b.intro_beats_per_bar = 3,
            |b| b.duration_ms = 7_500,
        ] {
            let mut other = b.clone();
            spoil(&mut other);
            unchanged(p.clone(), &other);
        }
    }

    /// Into a drop, DJ thins the outgoing song out with a rising high-pass over the two bars before the swap;
    /// The short blend leaves it whole.
    #[test]
    fn dj_builds_a_riser_into_the_drop() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, ..track(128.0) };
        let a = track(128.0);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let swap = swap_at(&p);
        let h = p.high_pass.expect(&p.reason);
        assert_eq!((h.end_ms, h.from_hz), (swap, RISER_FROM_HZ), "{}", p.reason);
        assert!((150.0..=RISER_TO_HZ).contains(&h.to_hz), "its bass out, its body left: {h:?}");
        let riser = (p.out_song_ms(swap as f64) - p.out_song_ms(h.start_ms as f64)) / bar;
        assert!((riser - RISER_BARS as f64).abs() < 0.01, "{riser} bars of riser: {}", p.reason);
        let noise = p.noise.expect(&p.reason).window;
        assert_eq!((noise.start_ms, noise.end_ms), (h.start_ms, swap), "noise rises with it");
        lands_on_swap(&p, &a, b.drop_ms);
        let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!((smooth.high_pass, smooth.noise), (None, None), "{}", smooth.reason);
        let off = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..dj() });
        assert_eq!((off.high_pass, off.noise), (None, None), "filters off: {}", off.reason);
    }

    /// A tracker that slips half a beat for a stretch, or a band that plays on at another tempo, breaks an end in two:
    /// the mix takes the stretch it wants, not the longest.
    #[test]
    fn a_mix_takes_the_steady_stretch_it_needs() {
        let beat = 500.0;
        let a = TrackAnalysis { outro_beats: beats_at(180_120.0, 240_000.0, |_| 0.0), ..track(120.0) };
        // The opening it would come in on is steady for 24 bars, then the count slips and runs on for longer.
        let at = |k: usize| 120.0 + beat * (k as f64 + if k >= 96 { 0.5 } else { 0.0 });
        let beats: Vec<crate::types::Beat> = (0..240).map(|k| crate::types::Beat { at_ms: at(k).round() as i64, downbeat: k % 4 == 0, sure: true }).collect();
        let b = TrackAnalysis { intro_beats: beats, intro_grid_from_ms: at(96) as i64, intro_grid_to_ms: at(239) as i64, intro_beat_offset_ms: at(96), ..track(120.0) };
        let found = other_grids(&at_start(&b).0, false, false);
        assert_eq!(found.len(), 1, "the one before the slip");
        assert!(grid_ok(&found[0]) && found[0].intro_grid_to_ms <= at(95) as i64 + 1 && found[0].intro_beats.len() == 96, "{:?}", found[0].intro_beats.len());
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        assert!(p.in_start_ms < 10_000, "comes in on its opening: {} {}", p.in_start_ms, p.reason);
        // One grid all through leaves nothing else to try.
        assert!(other_grids(&at_start(&track(120.0)).0, false, false).is_empty());
    }

    #[test]
    fn prefer_a_clean_phrase_over_a_slightly_louder_entrance() {
        let clean = |cost| rank_handoff(1.4, 1.0, 1.0, cost);
        let loud = |cost| rank_handoff(1.4, -4.0, 2.5, cost);
        assert!(loud(None) > clean(None));
        assert!(clean(Some(5.0)) > loud(Some(18.0)));
        assert!(loud(Some(80.0)) >= loud(None) - 0.25);
        assert!(clean(Some(0.0)) <= clean(None) + 0.25);
    }

    #[test]
    fn a_singer_can_anticipate_the_first_hit_by_less_than_a_bar() {
        let n = Edge::LEVELS;
        let mut b = TrackAnalysis {
            vocal_start_ms: 8_640, vocal_end_ms: 90_000,
            head: Some(Edge { parts: vec![160; 4 * n], ..Edge::default() }), ..track(86.0)
        };
        let vocal = 3 * n;
        b.head.as_mut().unwrap().parts[vocal + 43..vocal + 51].fill(32);
        assert!(moves::enters_mid_line(&b, 9_300.0));
        assert!(!moves::enters_mid_line(&b, 8_700.0), "the attack belongs on the hit");
        b.head.as_mut().unwrap().parts[vocal + 43..vocal + 46].fill(160);
        assert!(!moves::enters_mid_line(&b, 9_300.0), "the voice starts on the hit");
    }

    #[test]
    fn a_drop_over_two_already_locked_grooves_needs_no_roll() {
        let mut a = profiled(track(120.0), band);
        let mut b = a.clone();
        a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
        b.intro_beats = beats_at(120.0, 60_000.0, |_| 0.0);
        let mut p = blank(TransitionKind::BeatMatched, 220_120, 120, 20_000, String::new());
        p.in_fade_end_ms = 2_000;
        p.out_fade_start_ms = 12_000;
        let original = p.clone();
        assert!(!moves::roll(&mut p, &a, &b, 500.0, false));
        assert_eq!(p, original, "keep the original handoff and fade");
        // The BPM tags agree in both cases. Here the new song actually
        // stops for a bar, so the old kick can supply the missing build.
        b.intro_beats.retain(|beat| !(10_120..12_120).contains(&beat.at_ms));
        assert!(moves::roll(&mut p, &a, &b, 500.0, false));
    }

    #[test]
    fn a_half_time_count_can_share_the_beat_but_an_offbeat_cannot() {
        let mut a = profiled(track(120.0), band);
        let mut b = a.clone();
        a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
        b.intro_bpm = 60.0;
        b.intro_beats = beats_at(120.0, 60_000.0, |_| 0.0);
        b.intro_beats.retain(|beat| beat.at_ms % 1_000 == 120);
        let p = blank(TransitionKind::BeatMatched, 220_120, 120, 20_000, String::new());
        assert!(moves::shared_groove(&p, &a, &b, 12_000.0, 500.0));
        for beat in &mut b.intro_beats { beat.at_ms += 250; }
        assert!(!moves::shared_groove(&p, &a, &b, 12_000.0, 500.0));
    }

    #[test]
    fn a_roll_needs_time_to_hear_both_grooves_before_the_drop() {
        let mut a = profiled(track(120.0), band);
        a.outro_beats = beats_at(180_120.0, 240_000.0, |_| 0.0);
        let b = track(120.0);
        // Ten bars on the clock, but only two before the bass changes.
        // The first bar fades in and a roll would replace the entire second.
        let mut p = blank(TransitionKind::BeatMatched, 220_120, 0, 20_000, String::new());
        p.in_fade_end_ms = 2_000;
        p.out_fade_start_ms = 4_000;
        assert!(!moves::roll(&mut p, &a, &b, 500.0, false));
        assert_eq!(p.out_fade_end_ms, 20_000);
        assert!(p.roll.is_none());

        let clash = TrackAnalysis { key: camelot(6, false), ..b.clone() };
        assert!(moves::roll(&mut p.clone(), &a, &clash, 500.0, false));

        // The same pickup with an extra bar establishes the new song first.
        p.out_fade_start_ms = 6_000;
        assert!(moves::roll(&mut p, &a, &b, 500.0, false));
        assert!(!p.roll.unwrap().incoming);
    }

    #[test]
    fn the_roll_ends_on_the_drop_and_leaves_the_singer_alone() {
        let beat = 60_000.0 / 128.0;
        let b = TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, ..track(128.0) };
        let mut a = profiled(track(128.0), band);
        let build = |a: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(&b), 240_000, 240_000, s);
        assert!(build(&a, &dj()).roll.is_none(), "no beat heard to roll");
        a.outro_beats = (381..=510).map(|k| crate::types::Beat {
            at_ms: (120.0 + k as f64 * beat).round() as i64, downbeat: k % 4 == 0, sure: true,
        }).collect();
        // Two bars, from the attack of a beat, silent just before the drop, over a filter closing in.
        let p = build(&a, &dj());
        let roll = p.roll.expect(&p.reason);
        let from = p.out_start_ms as f64 + p.out_heard_ms(roll.start_ms as f64) + 6.0;
        assert!(a.outro_beats.iter().any(|x| (x.at_ms as f64 - from).abs() <= 1.0), "{from}: {p:?}");
        assert_eq!(roll.end_ms, swap_at(&p));
        assert!(((roll.end_ms - roll.start_ms) as f64 - 8.0 * beat).abs() <= 8.0 && (roll.beat_ms - beat).abs() < 0.1, "{roll:?}");
        assert!(p.out_fade_end_ms - p.out_fade_start_ms <= 30 && p.out_tail.is_none() && p.echo.is_none(), "gone with the drop: {p:?}");
        assert!(p.high_pass.is_some_and(|h| h.start_ms < roll.end_ms && h.end_ms == roll.end_ms));
        // One bar straight after another mix like it.
        let next = build(&a, &after(TransitionKind::BeatMatched)).roll.unwrap();
        assert!(((next.end_ms - next.start_ms) as f64 - 4.0 * beat).abs() <= 8.0, "{next:?}");
        // Not a word of it.
        a.vocal_end_ms = p.out_start_ms + p.out_heard_ms((roll.end_ms - 100) as f64) as i64;
        a.vocal_start_ms = a.vocal_end_ms - 30_000;
        assert!(build(&a, &dj()).roll.is_none());
        assert!(build(&a, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() }).roll.is_none(), "not in the short blend");
    }

    /// A song sung to its last word leaves nothing of its own to roll: the next one's last bar before its drop is rolled
    /// under it, which takes nothing from the way it goes out.
    #[test]
    fn a_song_sung_to_the_end_drops_out_of_the_next_ones_roll() {
        let beat = 60_000.0 / 128.0;
        let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 239_000, ..track(128.0) }, band);
        let mut b = profiled(TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, ..track(128.0) }, band);
        let build = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), 240_000, 240_000, s);
        let plain = build(&b, &dj());
        assert!(plain.roll.is_none(), "no beat heard to roll");
        b.intro_beats = (0..=128).map(|k| crate::types::Beat {
            at_ms: (120.0 + k as f64 * beat).round() as i64, downbeat: k % 4 == 0, sure: true,
        }).collect();
        let p = build(&b, &dj());
        let roll = p.roll.expect(&p.reason);
        assert!(roll.incoming && roll.end_ms == swap_at(&p) && ((roll.end_ms - roll.start_ms) as f64 - 4.0 * beat).abs() <= 8.0, "{roll:?}: {}", p.reason);
        let from = p.in_start_ms as f64 + p.in_song_ms(roll.start_ms as f64) + 6.0;
        assert!(b.intro_beats.iter().any(|x| (x.at_ms as f64 - from).abs() <= 1.0), "{from}: {p:?}");
        assert_eq!((p.out_fade_start_ms, p.out_fade_end_ms, p.out_tail), (plain.out_fade_start_ms, plain.out_fade_end_ms, plain.out_tail), "goes out as it did");
        // Neither a word of the next song nor a drummer's own time.
        let sung = TrackAnalysis { vocal_start_ms: b.drop_ms - 3_000, vocal_end_ms: 200_000, ..b.clone() };
        assert!(build(&sung, &dj()).roll.is_none(), "{}", build(&sung, &dj()).reason);
        let loose = TrackAnalysis { intro_stability: 0.8, ..b.clone() };
        assert!(build(&loose, &dj()).roll.is_none(), "{}", build(&loose, &dj()).reason);
    }

    #[test]
    fn the_glow_clears_for_an_opening_voice_or_kick() {
        let a = TrackAnalysis { exit_ms: 234_000, ..track(128.0) };
        let reverb = |b: &TrackAnalysis| {
            let p = plan(Some(&a), Some(b), 240_000, 240_000, &AutoMixSettings { beat_match: false, ..Default::default() });
            p.reverb.expect(&p.reason)
        };
        let open = reverb(&track(120.0));
        for busy in [profiled(track(120.0), band), TrackAnalysis { vocal_start_ms: 350, vocal_end_ms: 220_000, ..track(120.0) }] {
            let short = reverb(&busy);
            assert_eq!(short.decay_s, 2.0);
            assert!(short.decay_s < open.decay_s && short.wet_db < open.wet_db);
        }
    }

    /// A track whose singing ends `bars_left` bars before its music does, with nothing after the music.
    fn sung_until(bars_left: f64) -> (TrackAnalysis, i64) {
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
        let vocal_end = (end - bars_left * bar) as i64;
        (TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) }, vocal_end)
    }

    /// Two songs that cannot be locked and allow no move fade as long in DJ as in the short blend: eight bars, four over two
    /// voices; a DJ set runs its songs into one another, not past each other.
    #[test]
    fn fallback_fades_run_their_bars() {
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let (a, _) = sung_until(8.0);
        let quiet = track(181.0);
        let sung = TrackAnalysis { vocal_start_ms: 200, vocal_end_ms: 200_000, ..track(181.0) };
        let off = |style: MixStyle, max_transition_s: f32| AutoMixSettings { filter_effects: false, style, max_transition_s, max_tempo_change_pct: 0.999 * style.tempo_pct(), ..Default::default() };
        for (b, bars) in [(&quiet, 8.0), (&sung, 4.0)] {
            for s in [off(MixStyle::Dj, 40.0), off(MixStyle::ShortBlend, 40.0)] {
                let p = plan(Some(&a), Some(b), 240_000, 240_000, &s);
                assert_eq!(p.kind, TransitionKind::MixRampFade, "{:?}: {}", s.style, p.reason);
                assert!((p.out_fade_end_ms as f64 - bars * bar).abs() <= 1.0, "{:?}: {bars} bars: {p:?}", s.style);
            }
        }
    }

    /// A song dying away over its last bars (turning quiet well before its music ends): a fallback fade on its grid
    /// leaves before it turns quiet, as an effect does, not over the dying tail with the next song rising from near
    /// silence.
    #[test]
    fn fades_leave_before_a_song_turns_quiet() {
        let beat: f64 = 60_000.0 / 128.0;
        let a = TrackAnalysis { mixramp_end_ms: 226_000, ..sung_until(0.0).0 };
        let b = TrackAnalysis { vocal_start_ms: 200, vocal_end_ms: 200_000, beats_per_bar: 3, ..track(181.0) };
        for style in [MixStyle::Dj, MixStyle::ShortBlend] {
            let s = AutoMixSettings { filter_effects: false, style, max_transition_s: style.longest_s() as f32, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
            assert!((p.out_start_ms + p.duration_ms) as f64 <= 226_000.0 + beat + 1.0, "{p:?}");
        }
    }

    #[test]
    fn mixes_wait_for_the_last_line() {
        // Sung to the last bar: the bass swaps once the line ends, not on the outro line before it.
        let (a, vocal_end) = sung_until(1.0);
        let b = track(128.0);
        let swap_in_a = |a: &TrackAnalysis, s: &AutoMixSettings| {
            let p = plan(Some(a), Some(&b), 238_500, 240_000, s);
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            p.out_start_ms as f64 + p.out_song_ms(swap_at(&p) as f64)
        };
        let half_beat = 30_000.0 / 128.0;
        for s in [AutoMixSettings { max_transition_s: 40.0, ..Default::default() }, dj()] {
            assert!(swap_in_a(&a, &s) >= vocal_end as f64 - half_beat, "{:?}", s.style);
            let unsung = TrackAnalysis { vocal_end_ms: 0, ..a.clone() };
            assert!(swap_in_a(&unsung, &s) < vocal_end as f64 - half_beat, "{:?}: unsung, it swaps earlier", s.style);
        }
    }

    #[test]
    fn one_deck_advances_while_the_other_repeats() {
        let bar = 1_875;
        for left in [8.0, 10.0, 12.0, 14.0] {
            let a = sung_bars(sung_until(left).0);
            for lead in [4, 6, 8] {
                let b = TrackAnalysis {
                    drop_ms: 120 + lead * bar, intro_end_ms: 120 + lead * bar, drop_runup_tonal_db: -6.0,
                    ..profiled(track(128.0), band)
                };
                let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
                assert!(p.out_loop.is_none() || p.in_loop.is_none(), "{left} left, {lead} in: {}", p.reason);
                check_skip(&p, &a, &b, 238_500);
            }
        }
    }

    #[test]
    fn a_repeated_riff_does_not_run_over_the_opening_verse() {
        let bar = 1_875;
        let a = sung_bars(sung_until(8.0).0);
        let b = TrackAnalysis {
            drop_ms: 120 + 16 * bar, intro_end_ms: 120 + 16 * bar, steady_intro_ms: 120 + 2 * bar,
            vocal_start_ms: 120 + 2 * bar, vocal_end_ms: 205_000, ..track(128.0)
        };
        let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
        let landing = p.in_start_ms as f64 + p.in_song_ms(swap_at(&p) as f64);
        assert!(p.out_loop.is_none() || landing <= (b.vocal_start_ms + 2 * bar) as f64, "{}", p.reason);
    }

    #[test]
    fn dj_loops_the_bars_after_the_singing() {
        // Sung until eight bars from its end, under a 16-bar run-up from an intro too unsteady to loop: rather than lay
        // the run-up over the singing, DJ plays its own bars, then its last four round, the four before them unsung too
        // (a held last note trails the singing), heard at most three times and landing on the swap at their end;
        // The short blend plays the song's own bars.
        let (a, vocal_end) = sung_until(8.0);
        let bar = 4.0 * 60_000.0 / 128.0;
        let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, intro_end_ms: (120.0 + 16.0 * bar) as i64, steady_intro_ms: (120.0 + 2.0 * bar) as i64, ..track(128.0) };
        let sung = sung_bars(a.clone());
        let p = plan(Some(&sung), Some(&b), 238_500, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let l = p.out_loop.expect(&p.reason);
        assert!(l.at_ms > 0 && (p.out_start_ms + l.at_ms) as f64 >= vocal_end as f64 + 4.0 * bar - 1.0 && (l.ms as f64 - 4.0 * bar).abs() < 1.0, "{p:?}");
        let swap = swap_at(&p) as f64;
        assert!((p.out_heard_ms(swap - 1.0) - (l.at_ms + l.ms) as f64).abs() < 2.0 && plays_to_swap(&p) <= moves::MAX_LOOP_PLAYS + 1e-6, "on the swap at the slice's end: {p:?}");
        let smooth = plan(Some(&sung), Some(&b), 238_500, 240_000, &AutoMixSettings::default());
        assert_eq!(smooth.out_loop, None, "{}", smooth.reason);
        // Bars that do not come round four bars on would be heard to jump at the seam; bars that fade out, even 0.6 dB a
        // bar, jump back up each time round; bars with any voice in them repeat it; and the bars just after the singing
        // may hold its last note: none is looped, where the same bars unsung, level and alike are.
        let unsung = profiled(a.clone(), band);
        assert!(plan(Some(&unsung), Some(&b), 238_500, 240_000, &dj()).out_loop.is_some());
        let moving = profiled(a.clone(), |i| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), repeat8: Some(0.5), ..band(i) });
        let fading = profiled(a.clone(), |i| BarProfile { level_db: -4.0 * i as f32, ..band(i) });
        let fading_gently = profiled(a.clone(), |i| BarProfile { level_db: -0.6 * i as f32, ..band(i) });
        let voiced = profiled(a.clone(), |i| BarProfile { voice: 0.6, ..band(i) });
        let backing = profiled(a.clone(), |i| BarProfile { voice: 0.15, ..band(i) });
        let (just_sung, _) = sung_until(5.0);
        for a in [moving, fading, fading_gently, voiced, backing, sung_bars(just_sung)] {
            let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
            assert_eq!(p.out_loop, None, "{}", p.reason);
        }
    }

    /// Thirteen unsung bars at the end, the last one decaying, under a 16-bar run-up: DJ loops bars before the last,
    /// four clear of the singing, lands on the swap at their end, then lets the song go on into its last bar rather
    /// than skip it.
    #[test]
    fn a_loop_released_lets_the_song_go_on() {
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let (a, vocal_end) = sung_until(13.0);
        let last = |x: &BarProfile| x.start_ms as f64 + bar > 238_500.0 - bar;
        let a = sung_bars(a);
        let a = TrackAnalysis { outro_bars: a.outro_bars.iter().map(|x| if last(x) { BarProfile { level_db: -12.0, ..*x } } else { *x }).collect(), ..a };
        let b = TrackAnalysis { drop_ms: (120.0 + 16.0 * bar) as i64, intro_end_ms: (120.0 + 16.0 * bar) as i64, steady_intro_ms: (120.0 + 2.0 * bar) as i64, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 238_500, 240_000, &dj());
        let l = p.out_loop.expect(&p.reason);
        let slice_end = (p.out_start_ms + l.at_ms + l.ms) as f64;
        assert!(l.rounds.is_some() && (p.out_start_ms + l.at_ms) as f64 >= vocal_end as f64 + 4.0 * bar - 1.0, "looped clear of the singing, then released: {p:?}");
        assert!(plays_to_swap(&p) <= moves::MAX_LOOP_PLAYS + 1e-6 && (p.out_heard_ms(swap_at(&p) as f64 - 1.0) - (l.at_ms + l.ms) as f64).abs() < 2.0, "{p:?}");
        assert!(p.out_start_ms as f64 + p.out_heard_ms(p.duration_ms as f64) > slice_end + 0.5 * bar, "the song goes on past the slice: {p:?}");
        check_skip(&p, &a, &b, 238_500);
    }

    /// A loop's seam is the best of three: the bar after the slice like its first, the bar before it like its last, or
    /// the slice one texture from bar to bar; unmeasured, it is not known.
    #[test]
    fn a_loop_seam_is_how_the_slice_goes_round() {
        let bar = 2_000.0;
        let bars = |f: &dyn Fn(usize) -> BarProfile| (0..16).map(|i| BarProfile { start_ms: i as i64 * 2_000, ..f(i) }).collect::<Vec<_>>();
        let at = |r1: Option<f32>, r4: Option<f32>| BarProfile { repeat1: r1, repeat4: r4, ..Default::default() };
        let cases: [(Vec<BarProfile>, Option<f32>); 5] = [
            (bars(&|i| at(Some(0.3), Some(if i == 4 { 0.9 } else { 0.4 }))), Some(0.9)),
            (bars(&|i| at(Some(0.3), Some(if i == 3 { 0.85 } else { 0.4 }))), Some(0.85)),
            (bars(&|i| at(Some(if (4..7).contains(&i) { 0.95 } else { 0.2 }), Some(0.4))), Some(0.95)),
            (bars(&|i| at(Some(if (4..6).contains(&i) { 0.95 } else { 0.2 }), Some(0.4))), Some(0.4)),
            (bars(&|_| at(None, None)), None),
        ];
        for (i, (b, want)) in cases.into_iter().enumerate() {
            assert_eq!(moves::seam(&b, 4.0 * bar, 4, bar), want, "case {i}");
        }
        // Eight bars each like the next but drifting (a riser): the first four are not like the four after them.
        let drifting = bars(&|i| BarProfile { repeat8: Some(0.4), ..at(Some(0.95), Some(if i < 4 { 0.5 } else { 0.95 })) });
        assert_eq!(moves::seam(&drifting, 0.0, 8, bar), Some(0.5), "a build is not one texture");
        let level = bars(&|_| BarProfile { repeat8: Some(0.4), ..at(Some(0.95), Some(0.95)) });
        assert_eq!(moves::seam(&level, 0.0, 8, bar), Some(0.95), "a held texture is");
        // Read at another tempo octave, the stored bars' repeats are not the planner's.
        let b = bars(&|_| at(Some(0.95), Some(0.95)));
        assert_eq!(moves::seam(&b, 4.0 * bar, 4, bar / 2.0), None);
    }

    /// Only a measured seam at the same level and with the same spectrum identifies a continuous recording.
    #[test]
    fn album_seams_run_on_only_where_the_sound_carries_on() {
        let edge = |db: f32, tilt: f32| Some(Edge { db, levels: vec![], bass_percent: vec![], waveform: vec![], harmony: vec![], tuning: 0.0, parts: vec![], mids: vec![], highs: vec![], bands: (0..8).map(|i| db - 3.0 - tilt * i as f32).collect(), chroma: vec![1.0 / 12.0_f32.sqrt(); 12] });
        let with = |tail, head| (TrackAnalysis { tail, ..track(120.0) }, TrackAnalysis { head, ..track(120.0) });
        let cases = [
            (edge(-24.0, 2.0), edge(-21.0, 2.5), true),
            (edge(-24.0, 2.0), edge(-80.0, 2.0), false),
            (edge(-70.0, 2.0), edge(-68.0, 2.0), false),
            (edge(-24.0, 2.0), edge(-12.0, 2.0), false),
            (edge(-24.0, 0.0), edge(-24.0, 4.0), false),
            (None, edge(-21.0, 2.0), false),
        ];
        for (i, (tail, head, runs)) in cases.into_iter().enumerate() {
            let (a, b) = with(tail, head);
            assert_eq!(runs_on(Some(&a), Some(&b), 240_000, 240_000), runs, "case {i}");
        }
        let (a, b) = with(edge(-24.0, 2.0), edge(-24.0, 2.0));
        assert!(!runs_on(Some(&a), Some(&b), 200_000, 240_000), "a stale measurement cannot identify a continuous recording");
    }

    /// Under a released loop the song heard after its rounds is the song past its slice, not as far on as it was read:
    /// a voice still singing there is one a bend would stretch.
    #[test]
    fn a_released_loop_is_heard_through_its_rounds() {
        let mut p = blank(TransitionKind::BeatMatched, 100_000, 0, 20_000, String::new());
        p.out_loop = Some(OutLoop { at_ms: 0, ms: 8_000, rounds: Some(1) });
        (p.tempo_ratio, p.bend) = (0.9, Some(Bend { start_ms: 16_500, end_ms: 20_000 }));
        assert!((p.out_heard_ms(16_500.0) - 8_500.0).abs() < 1.0, "half a second past the slice: {p:?}");
        let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 110_000, ..track(120.0) };
        assert!(stretched_singing(&p, &a, Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: false, line: None, over: None }).is_some(), "the bend would stretch its last line: {p:?}");
    }

    #[test]
    fn dj_tempo_bends_during_the_mix() {
        let (a, b) = (track(128.0), track(122.0));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let bend = p.bend.expect(&p.reason);
        assert_eq!((bend.end_ms, p.tempo_ramp_ms), (p.duration_ms, 0), "the incoming song is at its own tempo as the mix ends");
        let loop_end = p.in_loop.map_or(0, |l| l.ms * (l.repeats as i64 + 1));
        assert!(bend.start_ms >= loop_end && bend.start_ms <= swap_at(&p) && (p.in_ratio_at(p.duration_ms as f64) - 1.0).abs() < 1e-9, "{p:?}");
        // The outgoing song plays whole bars of its own under the bend, and the beats stay together.
        let bars = p.out_song_ms(p.duration_ms as f64) / (4.0 * 60_000.0 / 128.0);
        assert!(((bars * 4.0) - (bars * 4.0).round()).abs() < 0.01, "{bars} bars");
        swaps_on_both_downbeats(&p, &a, &b);
        for t in [bend.start_ms, (bend.start_ms + bend.end_ms) / 2, bend.end_ms] {
            let t = t as f64;
            assert!((p.in_ratio_at(t) - p.out_ratio_at(t) * p.tempo_ratio).abs() < 1e-9, "both decks at one tempo at {t}");
        }
        check_skip(&p, &a, &b, 240_000);
        // The short blend ramps after the mix.

        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert!(p.bend.is_none() && p.tempo_ramp_ms > 0, "{}", p.reason);
    }

    /// A tempo gap past the style's limit is met halfway, in both styles: the outgoing song alone glides, two percent
    /// a bar at most, to the tempo between the two; the incoming one comes in where the glide ends, both then at one
    /// tempo, each within half the gap of its own, the swap on a downbeat; after it the incoming one eases back. Past
    /// twice the limit no stretch meets it.
    #[test]
    fn tempos_past_the_limit_meet_halfway() {
        let a = track(128.0);
        for (s, bpm, met) in [(dj_apart(), 110.0, true), (dj_apart(), 104.0, false), (AutoMixSettings::default(), 118.0, true), (AutoMixSettings::default(), 110.0, false)] {
            let b = track(bpm);
            let pct = (128.0 / bpm - 1.0) * 100.0;
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            if !met {
                assert_ne!(p.kind, TransitionKind::BeatMatched, "{:?} {pct:.0} %: {}", s.style, p.reason);
                continue;
            }
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{:?} {pct:.0} %: {}", s.style, p.reason);
            let g = p.out_glide.expect(&p.reason);
            assert_eq!((g.window.start_ms, g.window.end_ms), (0, p.in_delay_ms), "the outgoing song glides alone until the incoming one comes in: {p:?}");
            let bars = p.out_song_ms(p.in_delay_ms as f64) / (4.0 * 60_000.0 / 128.0);
            let most = if s.style == MixStyle::Dj { DJ_RIDE_PCT[3] } else { 2.0 };
            assert!((g.to - 1.0).abs() * 100.0 <= most * bars + 0.01, "{bars} bars for {:.1} %", (g.to - 1.0) * 100.0);
            assert!((128.0 * g.to - bpm * p.tempo_ratio).abs() < 0.05, "one tempo: {p:?}");
            let half = ((128.0 / bpm).sqrt() - 1.0) * 100.0 + 0.1;
            assert!((g.to - 1.0).abs() * 100.0 <= half && (p.tempo_ratio - 1.0).abs() * 100.0 <= half, "each within half the gap: {p:?}");
            assert!(p.bend.is_none() && p.tempo_ramp_ms > 0, "eased back after: {p:?}");
            swaps_on_both_downbeats(&p, &a, &b);
            check_skip(&p, &a, &b, 240_000);
        }
    }

    #[test]
    fn a_slowdown_may_be_wider_than_the_speed_up_that_mirrors_it() {
        // 9.91 % slower is within a tenth; the way back would go 11 % fast.
        let p = plan(Some(&track(100.0)), Some(&track(111.0)), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.bend.is_none() && p.tempo_ramp_ms > 0, "{}", p.reason);
    }

    #[test]
    fn a_tempo_limit_override_also_controls_meeting_halfway() {
        let (a, b) = (profiled(track(128.0), band), profiled(track(114.0), band));
        for max_tempo_change_pct in [0.0, 3.0, f32::NAN] {
            let s = AutoMixSettings { max_tempo_change_pct, ..dj() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.out_glide.is_none() && p.tempo_ratio == 1.0, "{}", p.reason);
        }
        let b = track(100.);
        let a = track(121.5);
        let preset = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(preset.tempo_ratio > 1.11 && preset.tempo_ratio <= 1.12, "{}", preset.reason);
        let limited = AutoMixSettings { max_tempo_change_pct: 11., ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &limited);
        assert!(p.tempo_ratio <= 1.11 && tempo_reach(&limited) < 0.215, "{}", p.reason);
    }

    #[test]
    fn a_tempo_change_respects_the_overlap_limit_in_wall_time() {
        let a = track(128.0);
        for (style, bpm) in [(MixStyle::Dj, 122.0), (MixStyle::ShortBlend, 118.0)] {
            let s = AutoMixSettings { style, max_transition_s: 8.0, max_tempo_change_pct: style.tempo_pct(), ..Default::default() };
            let p = plan(Some(&a), Some(&track(bpm)), 240_000, 240_000, &s);
            assert!(p.kind.beat_matched(), "{p:?}");
            assert!(p.duration_ms - p.in_delay_ms <= 8_000, "{p:?}");
        }
    }

    #[test]
    fn a_solo_glide_needs_music_through_the_entry() {
        let b = track(114.0);
        let mut a = track(128.0);
        let make = |a: &TrackAnalysis| plan(Some(a), Some(&b), 240_000, 240_000, &dj());
        let p = make(&a);
        assert!(p.out_glide.is_some());
        let mut tail = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
        let landing = p.out_start_ms + p.out_song_ms(p.in_delay_ms as f64) as i64;
        let from = ((landing - 180_000 - 1500) / Edge::LEVEL_MS) as usize;
        tail.levels[from..].fill(72);
        a.tail = Some(tail);
        let replanned = make(&a);
        let lands = |p: &TransitionPlan| p.out_start_ms + p.out_song_ms(p.in_delay_ms as f64) as i64;
        assert!(replanned.out_glide.is_none() || lands(&replanned) <= landing - 1500, "{replanned:?}");
    }

    #[test]
    fn dj_lands_the_drop_on_the_last_one() {
        let bar = 4.0 * 60_000.0 / 128.0;
        // The last chorus 20 bars before the last downbeat, the incoming drop eight bars in.
        let a = TrackAnalysis { last_drop_ms: (120.0 + 107.0 * bar) as i64, ..track(128.0) };
        let b = TrackAnalysis { drop_ms: (120.0 + 8.0 * bar) as i64, ..track(128.0) };
        let b = TrackAnalysis { vocal_start_ms: b.drop_ms, vocal_end_ms: 200_000, ..b };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.reason.contains("double drop"), "{}", p.reason);
        lands_on_swap(&p, &a, b.drop_ms);
        assert!((p.out_start_ms as f64 + p.out_song_ms(swap_at(&p) as f64) - a.last_drop_ms as f64).abs() < 2.0, "{p:?}");
        check_skip(&p, &a, &b, 240_000);
        // Not in the short blend, not over two voices, not across keys that do not blend.
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert!(!p.reason.contains("double drop"), "{}", p.reason);
        let sung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: a.last_drop_ms + (8.0 * bar) as i64, ..a.clone() };
        let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj());
        assert!(!p.reason.contains("double drop"), "{}", p.reason);
        let far = TrackAnalysis { key: camelot(2, false), ..b.clone() };
        let p = plan(Some(&a), Some(&far), 240_000, 240_000, &dj());
        assert!(!p.reason.contains("double drop"), "{}", p.reason);
    }

    /// `check_skip` without analyses.
    fn check_skip_blind(p: &TransitionPlan, out_dur: i64) {
        assert!(p.in_start_ms <= MAX_SKIP_MS && out_dur - (p.out_start_ms + p.duration_ms) <= MAX_SKIP_MS, "{p:?}");
    }

    #[test]
    fn unanalysed_is_equal_power_fade() {
        let s = AutoMixSettings { max_transition_s: 8.0, ..Default::default() };
        let p = plan(None, None, 200_000, 180_000, &s);
        assert_eq!(p.kind, TransitionKind::EqualPowerFade);
        assert_eq!(p.fade_curve, FadeCurve::EqualPower);
        assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (192_000, 0, 8000));
        assert_eq!((p.bass_swap, p.low_pass, p.tempo_ratio), (None, None, 1.0));
        check_skip_blind(&p, 200_000);
        // Capped, and at most a third of a short track.
        let p = plan(None, None, 200_000, 180_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
        assert_eq!(p.duration_ms, 12_000);
        let p = plan(None, None, 200_000, 36_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
        assert_eq!(p.duration_ms, 12_000);
        let p = plan(None, None, 200_000, 33_000, &AutoMixSettings { max_transition_s: 30.0, ..Default::default() });
        assert_eq!(p.duration_ms, 11_000);
    }

    /// An interlude or a skit plays whole: nothing is mixed into it or out of it, analysed or not.
    #[test]
    fn an_interlude_is_not_mixed() {
        let s = AutoMixSettings { max_transition_s: 8.0, ..Default::default() };
        let (song, skit) = (track(128.0), TrackAnalysis { duration_ms: 9_000, ..track(128.0) });
        for (out, inc, out_ms, in_ms) in [(None, None, 200_000, 9_000), (None, None, 9_000, 200_000), (Some(&song), Some(&skit), 240_000, 9_000), (Some(&skit), Some(&song), 9_000, 240_000)] {
            let p = plan(out, inc, out_ms, in_ms, &s);
            assert_eq!((p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms), (TransitionKind::Gapless, out_ms, 0, 0), "{}", p.reason);
        }
        assert_ne!(plan(None, None, 200_000, INTERLUDE_MS, &s).kind, TransitionKind::Gapless);
    }

    #[test]
    fn stale_analysis_and_album_order() {
        // Stale analysis ignored.
        let a = TrackAnalysis { duration_ms: 300_000, ..track(128.0) };
        let p = plan(Some(&a), None, 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::EqualPowerFade);

        // Same album in order is gapless.
        let s = AutoMixSettings { gapless: true, ..Default::default() };
        let p = plan(Some(&track(128.0)), Some(&track(128.0)), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::Gapless);
        assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (240_000, 0, 0));
    }

    /// Where the bass has changed hands, relative to the start of the mix.
    fn swap_at(p: &TransitionPlan) -> i64 {
        p.bass_swap.map_or(-1, |s| s.at_ms + s.len_ms)
    }

    /// Where `t` of the incoming track (its own time) is heard, relative to the start of the mix.
    fn lands(p: &TransitionPlan, t: i64) -> f64 {
        (t - p.in_start_ms) as f64 / p.tempo_ratio
    }

    /// Whether `t` of the outgoing track is on one of its downbeats.
    fn on_downbeat(a: &TrackAnalysis, t: f64) -> bool {
        let beats = (t - a.beat_offset_ms) / (60_000.0 / a.bpm);
        (beats - beats.round()).abs() < 0.01 && (beats.round() as i64).rem_euclid(4) == a.downbeat_phase as i64
    }

    /// An end whose grid holds over a run of it only (a live band's steady bars) is mixed inside the run.
    #[test]
    fn mixes_play_where_the_end_grids_hold() {
        let (beat, bar) = (60_000.0 / 128.0, 4.0 * 60_000.0 / 128.0);
        let (a, b) = (track(128.0), TrackAnalysis { drop_ms: (120.0 + 32.0 * 60_000.0 / 128.0) as i64, ..track(128.0) });
        let heard = |p: &TransitionPlan| (p.out_start_ms as f64, p.out_loop.map_or(locked_to(p), |_| p.out_start_ms as f64 + p.out_held_ms()));
        let played = |p: &TransitionPlan| (p.in_start_ms as f64, p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64));
        let free = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(free.kind, TransitionKind::BeatMatched, "{}", free.reason);
        // The outgoing grid holds up to 2 bars before where the free mix ends, the incoming one from 2 bars in.
        let to = (heard(&free).1 - 2.0 * bar) as i64;
        let a_held = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..a.clone() };
        let from = (120.0 + 2.0 * bar) as i64;
        let b_held = TrackAnalysis { intro_grid_from_ms: from, intro_grid_to_ms: from + (24.0 * bar) as i64, ..b.clone() };
        let p = plan(Some(&a_held), Some(&b_held), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let ((o0, o1), (i0, i1)) = (heard(&p), played(&p));
        assert!(o0 >= a_held.outro_grid_from_ms as f64 - beat / 2.0 && o1 <= to as f64 + beat / 2.0, "outgoing {o0}..{o1} past {to}: {p:?}");
        assert!(i0 >= from as f64 - beat / 2.0 && i1 <= b_held.intro_grid_to_ms as f64 + beat / 2.0, "incoming {i0}..{i1}: {p:?}");
        check_skip(&p, &a_held, &b_held, 240_000);
        // Gridded over the whole song instead, the span says nothing.
        let weak = TrackAnalysis { outro_bpm_confidence: 0.1, ..a_held.clone() };
        assert_eq!(at_end(&weak).0.outro_grid_to_ms, 0);
    }

    #[test]
    fn confident_grids_beat_match() {
        let s = AutoMixSettings::default();
        let (a, b) = (track(128.0), track(124.0));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        assert!((p.tempo_ratio - 128.0 / 124.0).abs() < 1e-9);
        assert!(p.keep_pitch);
        assert_eq!(p.tempo_ramp_beats, 32, "a 3 % change ramps back over 8 bars");
        let (beat, bar) = (60_000.0 / 128.0, 4.0 * 60_000.0 / 128.0);
        // The whole 8-bar intro under the outgoing song, the swap at its end, one beat of tail (16 s at 128 BPM).
        assert_eq!(p.in_start_ms, 120);
        assert!((p.duration_ms as f64 - 8.0 * bar - beat).abs() <= 1.0, "{}: {}", p.duration_ms, p.reason);
        assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        assert!(on_downbeat(&a, p.out_start_ms as f64) && on_downbeat(&a, (p.out_start_ms + swap_at(&p)) as f64), "{}", p.out_start_ms);
        assert_eq!(p.bass_swap.unwrap().len_ms, bar.round() as i64, "The short blend hands the bass over across a bar");
        assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (0, swap_at(&p)));
        assert_eq!((p.out_fade_start_ms, p.out_fade_end_ms), (swap_at(&p), p.duration_ms));
        assert_eq!(p.fade_curve, FadeCurve::SineSquared);
        assert_eq!(p.low_pass, None, "same key: no low-pass");
        assert_eq!(p.in_gain_db, 0.0, "loudness matching is off by default");
        assert!(p.reason.contains("same key") && p.reason.contains("end of the intro"), "{}", p.reason);

        // With room for more, a longer tail after the swap.
        let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &long);
        assert!(p.duration_ms as f64 > 9.0 * bar && p.duration_ms <= 40_000, "{}", p.reason);
        assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
    }

    #[test]
    fn enters_on_the_drop() {
        // Intro ends 4 bars in, drop 8 bars in: the swap is on the drop.
        let beat: f64 = 60_000.0 / 128.0;
        let b = TrackAnalysis { intro_end_ms: (120.0 + 16.0 * beat) as i64, drop_ms: (120.0 + 32.0 * beat) as i64, ..track(128.0) };
        let a = track(128.0);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        assert!(p.reason.contains("on the drop"), "{}", p.reason);
        assert_eq!(p.in_start_ms, 120, "the whole run-up fits: nothing skipped");
        check_skip(&p, &a, &b, 240_000);

        // Drop 12 bars in: 4 bars (7.5 s) skipped to reach it. 20 bars in would skip 22 s: never.
        let b = TrackAnalysis { drop_ms: (120.0 + 48.0 * beat) as i64, intro_end_ms: (120.0 + 48.0 * beat) as i64, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        assert_eq!(p.in_start_ms, (120.0 + 16.0 * beat).round() as i64, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        let b = TrackAnalysis { drop_ms: (120.0 + 80.0 * beat) as i64, intro_end_ms: (120.0 + 80.0 * beat) as i64, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        assert!(lands(&p, b.drop_ms) > swap_at(&p) as f64, "the drop is out of reach: {}", p.reason);
        let long = AutoMixSettings { max_transition_s: 45.0, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &long);
        assert!((lands(&p, b.drop_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
    }

    #[test]
    fn chordless_runup_escapes_key_cap() {
        // Camelot 2 caps chords over chords at 8 bars; a 16-bar drum run-up still fits whole, a pad one does not.
        let beat: f64 = 60_000.0 / 128.0;
        let a = track(128.0);
        let drop = (120.0 + 64.0 * beat) as i64;
        let drums = TrackAnalysis { key: camelot(2, false), drop_ms: drop, intro_end_ms: drop, drop_runup_tonal_db: -12.0, ..track(128.0) };
        let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
        let p = plan(Some(&a), Some(&drums), 240_000, 240_000, &long);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!((lands(&p, drop) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        assert_eq!(p.in_start_ms, 120, "the whole intro under the outgoing song: {}", p.reason);
        assert!(p.reason.contains("without chords"), "{}", p.reason);
        check_skip(&p, &a, &drums, 240_000);
        let pads = TrackAnalysis { drop_runup_tonal_db: -1.0, ..drums };
        let p = plan(Some(&a), Some(&pads), 240_000, 240_000, &long);
        assert!(p.duration_ms as f64 <= 8.25 * 4.0 * beat + 1.0, "{}", p.reason);
        check_skip(&p, &a, &pads, 240_000);
    }

    #[test]
    fn instrumental_intro_starts_on_the_last_drop_and_lands_on_the_outro_phrase() {
        let bar = 2_000;
        let mut a = profiled(track(120.0), band);
        let last = a.outro_bars.last().unwrap().start_ms + bar;
        a.last_drop_ms = last - 16 * bar;
        a.outro_start_ms = a.last_drop_ms - 4 * bar;
        let b = profiled(TrackAnalysis { intro_end_ms: 120 + 16 * bar, ..track(120.0) }, band);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.out_start_ms, a.last_drop_ms, "{}", p.reason);
        assert_eq!(p.in_start_ms, 120);
        assert_eq!(p.in_delay_ms, 0);
        assert_eq!(p.out_start_ms + swap_at(&p), last);
    }

    #[test]
    fn swaps_on_phrase_lines() {
        // A 16-bar intro into a 16 s mix: a run-up of 4 or 8 bars, never 6.
        let beat: f64 = 60_000.0 / 128.0;
        let a = track(128.0);
        let b = TrackAnalysis { drop_ms: (120.0 + 64.0 * beat) as i64, intro_end_ms: (120.0 + 64.0 * beat) as i64, drop_runup_tonal_db: -12.0, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        let runup = swap_at(&p) as f64 / (4.0 * beat);
        assert!((runup - 4.0).abs() < 0.01 || (runup - 8.0).abs() < 0.01, "{runup}: {}", p.reason);
        check_skip(&p, &a, &b, 240_000);

        // Full start swaps on phrase line.
        // No intro or drop: in on the first downbeat, swap on a four-bar line.
        let b = TrackAnalysis { intro_end_ms: 100, ..track(128.0) };
        let a = track(128.0);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert_eq!(p.in_start_ms, 120);
        let bar = 4.0 * 60_000.0 / 128.0;
        let swap_bars = swap_at(&p) as f64 / bar;
        assert!(swap_bars.round() > 0.0 && (swap_bars - swap_bars.round()).abs() < 0.01 && swap_bars.round() as i64 % 4 == 0, "{swap_bars}: {}", p.reason);
        assert!(on_downbeat(&a, (p.out_start_ms + swap_at(&p)) as f64));
    }

    #[test]
    fn near_keys_filter() {
        let a = track(128.0);
        let b = TrackAnalysis { key: camelot(7, false), ..track(124.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.reason.contains("harmonic"), "{}", p.reason);
        let bar = 4.0 * 60_000.0 / 128.0;
        assert!(p.duration_ms as f64 > 9.0 * bar, "{}", p.duration_ms);
        assert_eq!(p.low_pass.map(|f| f.to_hz), Some(SWEEP_TO_HZ_SOFT), "soft low-pass");

        // Key distance two opens high pass.
        let a = track(128.0);
        let b = TrackAnalysis { key: camelot(2, false), ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.reason.contains("filter-open"), "{}", p.reason);
        assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.duration_ms);
        assert!(p.high_pass.is_some_and(|f| f.to_hz > 500.0), "filter-open high-pass");
        assert_eq!(p.low_pass, None);
    }

    #[test]
    fn short_outro_loops_unless_sung() {
        // Five bars of outgoing music, an 8-bar incoming intro: the last four outgoing bars loop under the run-up; of
        // six, a last bar that decays is left out of the loop, which ends on the bar before it.
        let beat = 60_000.0 / 128.0;
        let music = (5.0 * 4.0 * beat) as i64;
        let a = TrackAnalysis {
            silence_start_ms: 238_500 - music,
            silence_end_ms: 238_500,
            outro_start_ms: 238_500 - music,
            mixramp_end_ms: 238_500 - music / 2,
            ..track(128.0)
        };
        let a = profiled(a, band);
        let b = track(128.0);
        let bar = 4.0 * beat;
        let last = |x: &BarProfile| x.start_ms as f64 + bar > 238_500.0 - bar;
        let decaying = TrackAnalysis {
            outro_bars: a.outro_bars.iter().map(|x| if last(x) { BarProfile { level_db: -12.0, ..*x } } else { *x }).collect(),
            silence_start_ms: a.silence_start_ms - bar as i64,
            outro_start_ms: a.outro_start_ms - bar as i64,
            ..a.clone()
        };
        for (a, ends_on_last) in [(&a, true), (&decaying, false)] {
            let p = plan(Some(a), Some(&b), 240_000, 240_000, &dj());
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            let l = p.out_loop.expect(&p.reason);
            assert!(p.reason.contains("remix"), "{}", p.reason);
            assert!(p.duration_ms > l.ms);
            assert_eq!(p.in_start_ms, 120, "{}", p.reason);
            check_skip(&p, a, &b, 240_000);
            let slice_end = (p.out_start_ms + l.at_ms + l.ms) as f64;
            assert_eq!(a.outro_bars.iter().any(|x| last(x) && (x.start_ms as f64) < slice_end), ends_on_last, "{p:?}");
        }
        // Bars that do not come round are not looped even where nothing else fits.
        let moving = TrackAnalysis { outro_bars: a.outro_bars.iter().map(|x| BarProfile { repeat1: Some(0.5), repeat4: Some(0.5), repeat8: Some(0.5), ..*x }).collect(), ..a.clone() };
        let p = plan(Some(&moving), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.out_loop, None, "{}", p.reason);
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..a });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert_eq!(p.out_loop, None, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
    }

    #[test]
    fn tempo_matched() {
        let a = TrackAnalysis { bpm: 64.0, ..track(128.0) };
        let b = track(128.0);
        let s = AutoMixSettings { out_tag_bpm: 128.0, max_transition_s: 40.0, ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!((p.tempo_ratio - 1.0).abs() < 0.01, "folded to tag: ratio {}", p.tempo_ratio);

        // Half and double tempo match.
        let p = plan(Some(&track(174.0)), Some(&track(88.0)), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!((p.tempo_ratio - 174.0 / 176.0).abs() < 1e-9);
        assert_eq!(p.tempo_ramp_beats, 16);

        // Drifting band matched on end grids.
        let a = TrackAnalysis { stability: 0.0, ..track(128.0) };
        let b = TrackAnalysis { stability: 0.0, ..track(126.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);

        // Mixes at outro tempo.
        let a = TrackAnalysis { bpm: 100.0, ..track(128.0) };
        let p = plan(Some(&a), Some(&track(128.0)), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert_eq!(p.tempo_ratio, 1.0, "the ends already agree: {}", p.reason);
    }

    /// Past the tempo limits a pair is not beat-matched: the short blend melts it over instead.
    #[test]
    fn tempo_limits_hand_over() {
        let (a, b) = (track(128.0), track(104.0)); // 23 %: past twice the short blend's 6 %
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert!(p.kind == TransitionKind::FilterRide && p.reason.contains("melt") && p.reason.contains("tempo gap"), "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);

        let b = track(125.0); // 2.4 %: fine for time-stretch, too much for varispeed
        let s = AutoMixSettings { keep_pitch: false, ..Default::default() };
        assert_ne!(plan(Some(&a), Some(&b), 240_000, 240_000, &s).kind, TransitionKind::BeatMatched);
        let b = track(126.0); // 1.6 %
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched);
        assert!(!p.keep_pitch);

        let off = AutoMixSettings { beat_match: false, ..Default::default() };
        let p = plan(Some(&a), Some(&a), 240_000, 240_000, &off);
        assert_ne!(p.kind, TransitionKind::BeatMatched);
        assert!(p.reason.contains("beat matching off"));
    }

    #[test]
    fn weak_grids_are_not_beat_matched() {
        let a = track(128.0);
        for b in [
            TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(128.0) },
            TrackAnalysis { stability: 0.3, intro_stability: 0.3, ..track(128.0) },
            TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, ..track(128.0) },
        ] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
            assert_ne!(p.kind, TransitionKind::BeatMatched, "{b:?}");
            assert!(p.reason.contains("no reliable beat grid"));
        }

        // One grid aligns the fade (filters off, so no melt or afterglow is there to take it).
        // Outgoing grid only: 8 bars from an outgoing downbeat.
        let dry = AutoMixSettings { filter_effects: false, ..Default::default() };
        let (a, b) = (track(128.0), TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(128.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dry);
        assert_eq!(p.kind, TransitionKind::MixRampFade);
        assert!(p.reason.contains("downbeat-aligned") && p.reason.contains("bars out"), "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        let beat = 60_000.0 / 128.0;
        assert!((p.duration_ms as f64 - 8.0 * 4.0 * beat).abs() <= 1.0, "{}", p.duration_ms);
        let beats = (p.out_start_ms as f64 - 120.0) / beat;
        assert!((beats - beats.round()).abs() < 0.01 && (beats.round() as i64) % 4 == 0, "{beats}");

        // Incoming grid only: in on its first downbeat.
        let (a, b) = (TrackAnalysis { stability: 0.3, outro_stability: 0.3, ..track(128.0) }, track(128.0));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dry);
        assert!(p.reason.contains("bars in"), "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        assert_eq!(p.in_start_ms, 120);
    }

    /// `n` bars of `bar` ms from `from`, each as `f` makes it from its index.
    fn bars(from: f64, bar: f64, n: usize, f: impl Fn(usize) -> BarProfile) -> Vec<BarProfile> {
        (0..n).map(|i| BarProfile { start_ms: (from + i as f64 * bar).round() as i64, ..f(i) }).collect()
    }

    /// A band bar: drums on every beat and the bass, unsung.
    fn band(_: usize) -> BarProfile {
        BarProfile { level_db: 0.0, low_db: 0.0, pulse: 1.0, voice: 0.0, repeat1: Some(0.9), repeat4: Some(0.9), repeat8: Some(0.9), ..Default::default() }
    }

    /// A band's bar held back: its beat too far under a full band's to be set against it, the opening a long ride
    /// is for.
    fn held_back(i: usize) -> BarProfile {
        BarProfile { level_db: -10.0, low_db: -10.0, ..band(i) }
    }

    /// `t` with its opening's grid holding over its first two bars only: nothing locks to it, no loop ramp included.
    fn loose(t: TrackAnalysis) -> TrackAnalysis {
        let bar = 4.0 * 60_000.0 / t.bpm;
        TrackAnalysis { intro_grid_from_ms: t.beat_offset_ms as i64, intro_grid_to_ms: (t.beat_offset_ms + 2.0 * bar) as i64, ..t }
    }

    /// `t` profiled as a band, its bars sung up to its singing's end.
    fn sung_bars(t: TrackAnalysis) -> TrackAnalysis {
        let p = profiled(t.clone(), band);
        let sung = |x: &BarProfile| x.start_ms < t.vocal_end_ms && x.start_ms + bar_ms(&t) as i64 > t.vocal_start_ms;
        let voiced = |bars: &[BarProfile]| bars.iter().map(|x| BarProfile { voice: if sung(x) { 1.0 } else { 0.0 }, ..*x }).collect();
        TrackAnalysis { outro_bars: voiced(&p.outro_bars), intro_bars: voiced(&p.intro_bars), ..p }
    }

    /// `t`'s last 32 bars and first 32 as `f` makes them.
    fn profiled(t: TrackAnalysis, f: impl Fn(usize) -> BarProfile + Copy) -> TrackAnalysis {
        let bar = 4.0 * 60_000.0 / t.bpm;
        let last = t.beat_offset_ms + ((t.silence_end_ms as f64 - t.beat_offset_ms) / bar).floor() * bar - bar;
        TrackAnalysis { outro_bars: bars(last - 31.0 * bar, bar, 32, f), intro_bars: bars(t.beat_offset_ms, bar, 32, f), ..t }
    }

    #[test]
    fn switch_before_the_hidden_track_even_when_its_last_note_is_the_loudest() {
        let mut tail = Edge { levels: vec![36; Edge::LEVELS], ..Edge::default() };
        tail.levels[200..260].fill(200);
        tail.levels[260..290].fill(22);
        let mut a = sung_bars(TrackAnalysis {
            tail: Some(tail), exit_ms: 220_000, gap_ms: 220_000, gap_end_ms: 232_000,
            silence_end_ms: 238_000, vocal_start_ms: 14_000, vocal_end_ms: 220_000,
            ..track(150.0)
        });
        a.outro_bars.retain(|bar| bar.start_ms < a.gap_ms);
        let b = sung_bars(TrackAnalysis {
            head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }),
            vocal_start_ms: 6_000, vocal_end_ms: 180_000, ..track(98.0)
        });
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
        check_skip(&p, &a, &b, a.duration_ms);
        assert!(p.out_start_ms + p.in_heard_ms() <= a.gap_ms + MIN_FADE_MS, "{p:?}");
        assert!(p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "{p:?}");
        assert_eq!(hidden_track(&a, a.duration_ms), Some((220_000.0, 232_000.0)));
        a.vocal_end_ms += 1_000;
        assert_eq!(hidden_track(&a, a.duration_ms), None);
        a.vocal_end_ms = a.gap_ms;
        a.gap_end_ms = a.gap_ms + 5_000;
        assert_eq!(hidden_track(&a, a.duration_ms), None);
        a.gap_end_ms = a.gap_ms + 12_000;
        a.silence_end_ms = a.gap_end_ms + MAX_SKIP_MS + 1;
        assert_eq!(hidden_track(&a, a.silence_end_ms), None);
    }

    #[test]
    fn a_fading_answer_can_come_several_bars_after_the_last_clear_word() {
        let mut a = profiled(TrackAnalysis {
            vocal_start_ms: 8_000, vocal_end_ms: 223_000, exit_ms: 231_000,
            mixramp_end_ms: 236_000, ..track(120.0)
        }, |i| if i > 24 { held_back(i) } else { band(i) });
        let fade = |a: &TrackAnalysis| {
            let p = blank(TransitionKind::MixRampFade, 226_000, 100, 4_000, String::new());
            let p = shape_fade(p, Some(a), Some(&track(170.0)), &AutoMixSettings::default(), false, 12_000);
            p.out_start_ms + p.out_fade_start_ms
        };
        assert!(fade(&a) >= a.exit_ms);
        let timed = crate::types::VocalSpan { start_ms: 221_000, end_ms: a.vocal_end_ms };
        a.vocals.push(timed);
        assert!(fade(&a) < a.exit_ms);
        a.vocals.clear();
        for bar in &mut a.outro_bars { bar.level_db = 0.0; }
        assert!(fade(&a) < a.exit_ms);
    }

    #[test]
    fn a_quiet_line_returns_after_the_apparent_fade() {
        let last = crate::types::VocalSpan { start_ms: 208_000, end_ms: 234_000 };
        let edge = Edge { levels: vec![70; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        // The last syllable is quieter than the chorus and ends a second
        // before the lyric time. An uninterrupted fade would have no rise.
        let voice = Edge::LEVELS - 40..Edge::LEVELS - 35;
        let mut a = profiled(TrackAnalysis {
            tail: Some(edge), vocals: vec![last], vocal_end_ms: 225_000, ..track(120.)
        }, band);
        let b = profiled(track(95.), band);
        let answer = |a: &TrackAnalysis| moves::after_return(&unmatched(a, &b, &dj()), &b);
        assert!(answer(&a).is_none());
        a.tail.as_mut().unwrap().levels[voice.clone()].fill(32);
        assert!(answer(&a).is_none(), "no voice at the time the lyrics suggest");
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..][voice].fill(32);
        let p = answer(&a).expect("a line after the rest");
        assert!((hits_at(&p, p.in_start_ms) - 233_000).abs() <= 250);
        assert!(p.out_start_ms + p.out_fade_start_ms >= 232_750);
        a.vocals.clear();
        assert!(answer(&a).is_none(), "a level change alone is not a word");
    }

    #[test]
    fn two_spoken_lines_cross_quickly_only_if_the_opening_can_carry_the_fade() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge(28);
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let a = sung_bars(TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, vocal_start_ms: 5_000,
            vocal_end_ms: 238_200, bpm_confidence: 0.0, ..track(110.0)
        });
        for (level, range) in [(28, 800..=1100), (54, 1600..=2300)] {
            let b = sung_bars(TrackAnalysis {
                head: Some(edge(level)), silence_start_ms: 400, vocal_start_ms: 700, vocal_end_ms: 230_000,
                bpm_confidence: 0.0, ..track(170.0)
            });
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &AutoMixSettings::default());
            let crossing = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
            assert!(range.contains(&crossing), "{level}: {crossing} {p:?}");
            assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
            assert_eq!(p.in_start_ms, b.silence_start_ms);
        }
    }

    #[test]
    fn two_spoken_lines_keep_the_pickup_and_share_a_beat_when_the_fade_cannot_grow() {
        let a = sung_bars(TrackAnalysis {
            stop_ms: 236_000, vocal_start_ms: 5_000, vocal_end_ms: 236_000, ..track(120.0)
        });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 600, vocal_end_ms: 230_000, ..track(120.0) });
        let p = blank(TransitionKind::MixRampFade, 228_000, b.silence_start_ms, 8000, String::new());
        let p = shape_fade(p, Some(&a), Some(&b), &dj(), true, 8000);
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(first >= a.vocal_end_ms - 500, "{p:?}");
        assert_eq!(p.in_start_ms, b.silence_start_ms);
        assert!(p.in_fade_end_ms >= p.in_fade_start_ms + 900);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.vocal_end_ms);
        assert_eq!(p.duration_ms, 8000);
    }

    #[test]
    fn two_lead_singers_on_an_immediate_attack_share_at_most_one_beat() {
        let edge = || Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge();
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let a = sung_bars(TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, vocal_start_ms: 5_000,
            vocal_end_ms: 238_200, bpm_confidence: 0.0, ..track(110.0)
        });
        let b = sung_bars(TrackAnalysis {
            head: Some(edge()), silence_start_ms: 400, vocal_start_ms: 700, vocal_end_ms: 230_000,
            intro_beats: vec![crate::types::Beat { at_ms: 435, downbeat: true, sure: true }],
            bpm_confidence: 0.0, ..track(170.0)
        });
        for s in [AutoMixSettings::default(), dj_unmatched()] {
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
            let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
            assert!(first >= a.vocal_end_ms - 550, "{p:?}");
            assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
            // A DJ lets the song finish first.
            assert!(p.out_start_ms + p.in_fade_start_ms <= if s.style == MixStyle::Dj { a.vocal_end_ms } else { a.stop_ms - 400 });
        }
    }

    #[test]
    fn a_longer_crossfade_must_not_pull_the_next_singer_over_the_last_word() {
        let edge = || Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge();
        tail.levels[Edge::LEVELS - 9..].fill(120);
        let a = TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0,
            vocal_start_ms: 5000, vocal_end_ms: 238_200, ..track(116.0)
        };
        // The next singer comes in after a bar but before a bar and a half.
        // The instrumental is long enough to make room for the whole word.
        let b = sung_bars(TrackAnalysis {
            head: Some(edge()), silence_start_ms: 200, vocal_start_ms: 2650, vocal_end_ms: 230_000,
            bpm_confidence: 0.0, ..track(170.0)
        });
        for s in [AutoMixSettings::default(), dj()] {
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
            let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
            // A DJ does not wait for what is sung into a dead ending.
            let word = if s.style == MixStyle::Dj { a.stop_ms } else { a.vocal_end_ms };
            assert!(first >= word, "next singer at {first}, {}", p.reason);
            assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1800);
            assert!(p.vocal_duck.is_none());
            check_skip(&p, &a, &b, a.duration_ms);
            // If moving the music still leaves two voices, keep a real
            // fade and hold the incoming voice down through the release.
            let early = TrackAnalysis { vocal_start_ms: 500, ..b.clone() };
            let p = plan(Some(&a), Some(&early), a.duration_ms, early.duration_ms, &s);
            let duck = p.vocal_duck.expect("protect the last word");
            assert!(p.out_start_ms + duck.until_ms >= a.vocal_end_ms);
            assert!(duck.until_ms <= p.duration_ms && duck.release_ms > 0);
            assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1600);
        }
    }

    #[test]
    fn a_fading_bass_note_reaches_the_quiet_pickup() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge(14);
        tail.levels[Edge::LEVELS - 15..Edge::LEVELS - 10].fill(28);
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let a = TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
            bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
        };
        let fade = |level| {
            let b = TrackAnalysis {
                head: Some(edge(level)), silence_start_ms: 200, bpm_confidence: 0.0, ..track(170.0)
            };
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
            assert!(a.stop_ms - p.out_start_ms - p.in_fade_start_ms >= 1800, "{}", p.reason);
            check_skip(&p, &a, &b, a.duration_ms);
            p
        };
        assert!(fade(52).bass_swap.is_none(), "the incoming guitar cannot carry the bass yet");
        assert!(fade(18).bass_swap.is_some(), "keep the handover when both kicks are loud");
    }

    #[test]
    fn strings_carry_a_quiet_intro_to_its_first_chord() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        let mut tail = edge(20);
        tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(20);
        let mut a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
        let mut head = edge(38);
        head.levels[..28].fill(72);
        let mut b = profiled(TrackAnalysis { head: Some(head), key: camelot(6, false), ..track(95.) },
            |i| BarProfile { level_db: -15.0, pulse: 0.1, ..band(i) });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            moves::segues(&unmatched(a, b, &dj())).into_iter().map(|m| m.plan)
                .find(|m| m.in_start_ms == 100 && hits_at(m, 100) == 228_120).expect("a quiet instrumental opening")
        };
        let p = mix(&a, &b);
        let chord = hits_at(&p, 5_600) - p.out_start_ms;
        assert!(p.out_fade_start_ms >= chord - Edge::LEVEL_MS, "{p:?}");
        assert!(p.bass_swap.unwrap().at_ms >= chord);
        assert!(p.out_start_ms + p.out_fade_end_ms <= a.silence_end_ms);
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
        let drums = mix(&a, &b);
        assert_eq!(drums.out_fade_start_ms, drums.in_delay_ms, "keep a competing beat out");
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
        b.head.as_mut().unwrap().levels[..28].fill(43);
        let level = mix(&a, &b);
        assert_eq!(level.out_fade_start_ms, level.in_delay_ms, "a small fluctuation is no entrance");
    }

    #[test]
    fn a_quiet_guitar_reaches_its_first_chord_before_the_band_stops() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge(16);
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let a = TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
            vocal_start_ms: 5000, vocal_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
        };
        let mut head = edge(38);
        // A short pluck first. The sustained chord is too quiet to
        // count as the full band arriving and louder than the pickup.
        head.levels[..23].fill(62);
        head.levels[1] = 32;
        let b = sung_bars(TrackAnalysis {
            head: Some(head), silence_start_ms: 200, bpm_confidence: 0.0,
            vocal_start_ms: 9400, vocal_end_ms: 230_000, ..track(170.0)
        });
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &AutoMixSettings::default());
        let overlap = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
        assert!(overlap >= 4400 && p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms, "{overlap} ms before the stop, {}", p.reason);
        check_skip(&p, &a, &b, a.duration_ms);
    }

    #[test]
    fn a_loud_entrance_blends_before_a_measured_stop() {
        let edge = || Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge();
        tail.levels[Edge::LEVELS - 9..].fill(120);
        // No outgoing tempo for a filter ride. Both styles have a
        // measured stop and a final syllable just past the last hit.
        let a = TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_200,
            vocal_start_ms: 5000, vocal_end_ms: 238_200, bpm: 0.0, outro_bpm: 0.0, ..track(116.0)
        };
        let b = sung_bars(TrackAnalysis {
            head: Some(edge()), silence_start_ms: 200, vocal_start_ms: 60_000, vocal_end_ms: 230_000,
            bpm_confidence: 0.0, ..track(170.0)
        });
        for s in [AutoMixSettings::default(), dj()] {
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
            let overlap = a.stop_ms - p.out_start_ms - p.in_fade_start_ms;
            assert!(overlap >= 1800, "{overlap} ms, {}", p.reason);
            assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms, "{p:?}");
            assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 1500);
            assert!(p.reverb.is_none() && p.echo.is_none());
            check_skip(&p, &a, &b, a.duration_ms);
        }
    }

    #[test]
    fn a_short_pickup_can_land_on_the_last_clear_beat_of_a_cold_ending() {
        let mut tail = Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() };
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let beat = |at_ms, downbeat, sure| crate::types::Beat { at_ms, downbeat, sure };
        let a = sung_bars(TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_000,
            vocal_start_ms: 5000, vocal_end_ms: 238_200, outro_beats: vec![
                beat(236_850, false, true), beat(237_370, false, true), beat(237_890, true, false)
            ], ..track(115.0)
        });
        let mut head = Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() };
        head.levels[..13].fill(68);
        head.levels[13..18].fill(52);
        let mut b = sung_bars(TrackAnalysis {
            head: Some(head), silence_start_ms: 200, vocal_start_ms: 200, vocal_end_ms: 220_000,
            intro_beats: vec![beat(3590, true, true)], ..track(170.0)
        });
        let s = AutoMixSettings::default();
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        let hit = p.out_start_ms + p.in_delay_ms + 3590 - p.in_start_ms;
        assert_eq!(hit, 237_370);
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms);
        assert!(p.in_fade_end_ms <= p.duration_ms && p.in_fade_end_ms > hit - p.out_start_ms);
        assert!(p.reverb.is_none() && p.echo.is_none());
        b.intro_beats[0].sure = false;
        let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
        assert!(p.out_start_ms + 3590 - p.in_start_ms > a.stop_ms);
    }

    #[test]
    fn an_instrumental_riff_fills_a_recorded_fade_while_the_singer_trails_off() {
        let mut levels = vec![28; Edge::LEVELS];
        for (i, db) in levels[Edge::LEVELS - 50..].iter_mut().enumerate() {
            *db = 28 + (i * 2) as u8;
        }
        let a = sung_bars(TrackAnalysis {
            tail: Some(Edge { levels, ..Edge::default() }), mixramp_end_ms: 235_000,
            vocal_start_ms: 15_000, vocal_end_ms: 236_200, ..track(150.0)
        });
        let mut b = sung_bars(TrackAnalysis {
            head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }),
            vocal_start_ms: 50_000, vocal_end_ms: 160_000, ..track(98.0)
        });
        let faded = |b: &TrackAnalysis| {
            let mut p = blank(TransitionKind::MixRampFade, 230_000, 100, 8000, String::new());
            p.in_fade_end_ms = 6200;
            p.out_fade_start_ms = 6200;
            p.vocal_duck = Some(VocalDuck { until_ms: 6200, release_ms: 500, db: -18.0, hz: 1000.0 });
            p.bass_swap = Some(BassSwap { at_ms: 5700, len_ms: 1000, cut_hz: BASS_CUT_HZ });
            let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 12_000, slows: None, loose: false, line: None, over: None };
            finish_mix(&mut p, &a, b, room, &dj(), None);
            p
        };
        let p = faded(&b);
        let duck = p.vocal_duck.unwrap();
        assert!(duck.release_ms >= 2500 && duck.until_ms <= 5000);
        let bass = p.bass_swap.unwrap();
        assert!(bass.at_ms + bass.len_ms <= 5000 && bass.len_ms >= 1000);
        assert!(p.in_fade_end_ms <= 5500 && p.out_fade_start_ms < 5000);
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms && p.reverb.is_none());
        b.vocal_start_ms = 1500;
        let held = faded(&b);
        assert_eq!(held.vocal_duck.unwrap().until_ms, 6200);
        assert_eq!(held.out_fade_start_ms, 6200);
    }

    #[test]
    fn a_quiet_opening_blends_under_a_cold_ending_before_the_band_enters() {
        let mut tail = Edge { levels: vec![18; Edge::LEVELS], ..Edge::default() };
        tail.levels[Edge::LEVELS - 10..].fill(120);
        let a = sung_bars(TrackAnalysis {
            tail: Some(tail), stop_ms: 238_000, mixramp_end_ms: 238_000,
            vocal_start_ms: 5000, vocal_end_ms: 238_200, ..track(116.0)
        });
        let mut head = Edge { levels: vec![18; Edge::LEVELS], ..Edge::default() };
        head.levels[..18].fill(64);
        let b = sung_bars(TrackAnalysis {
            head: Some(head), silence_start_ms: 200, vocal_start_ms: 200, vocal_end_ms: 220_000,
            bpm_confidence: 0.0, ..track(170.0)
        });
        {
            let s = AutoMixSettings::default();
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
            let stop = a.stop_ms - p.out_start_ms;
            assert!(stop - p.in_delay_ms >= 1800 && stop - p.out_fade_start_ms >= 1500, "{p:?}");
            assert!(p.out_fade_end_ms >= stop && p.in_fade_end_ms <= stop + 500);
            assert!(p.reverb.is_none() && p.echo.is_none());
            assert_eq!(p.in_start_ms, b.silence_start_ms);
            assert!(matches!(p.opening, Some(crate::types::Opening::Lead { .. })));
            check_skip(&p, &a, &b, a.duration_ms);
        }
    }

    #[test]
    fn a_break_before_the_pickup_keeps_the_cues_and_catches_the_last_full_bar() {
        let a = TrackAnalysis {
            outro_bars: bars(220_000.0, 2000.0, 8, |i| BarProfile { level_db: if i < 3 { 0.0 } else { -16.0 }, ..band(i) }),
            ..track(120.0)
        };
        let b = TrackAnalysis { intro_bars: bars(0.0, 2000.0, 8, band), ..track(120.0) };
        let mut p = blank(TransitionKind::BeatMatched, 220_000, 0, 12_000, String::new());
        p.in_delay_ms = 6000;
        p.in_fade_start_ms = 6000;
        p.in_fade_end_ms = 9000;
        p.out_fade_start_ms = 9000;
        p.out_fade_end_ms = 12_000;
        let mut expected = p.clone();
        moves::carry_break(&mut p, &a, &b, &AutoMixSettings { filter_effects: false, ..dj() });
        assert_eq!(p, expected);
        moves::carry_break(&mut p, &a, &b, &dj());
        let room = p.reverb.unwrap();
        assert!(room.fill_break);
        assert_eq!((room.send.start_ms, room.send.end_ms), (4000, 6500));
        expected.reverb = Some(room);
        assert_eq!(p, expected);
        // An established beat on deck B already covers the same breakdown.
        p.reverb = None;
        p.in_delay_ms = 0;
        p.in_fade_start_ms = 0;
        p.in_fade_end_ms = 2000;
        moves::carry_break(&mut p, &a, &b, &dj());
        assert!(p.reverb.is_none());
    }

    #[test]
    fn a_fading_band_hands_over_early_unless_the_two_singers_need_the_space() {
        let mut a = track(120.0);
        let mut b = track(120.0);
        a.outro_bars = bars(220_000.0, 2000.0, 8, |i| BarProfile { level_db: -9.0, ..band(i) });
        b.intro_bars = bars(0.0, 2000.0, 8, band);
        let mut p = blank(TransitionKind::FilterRide, 220_000, 0, 12_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 7000, len_ms: 2000, cut_hz: 200.0 });
        p.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 8000, db: -24.0 });
        let mut early = p.clone();
        moves::carry_break(&mut early, &a, &b, &dj());
        let swap = early.bass_swap.unwrap();
        assert_eq!((early.in_fade_end_ms, swap.at_ms, swap.len_ms), (1500, 0, 1500));
        assert_eq!(early.held_back.unwrap().at_ms, early.in_fade_end_ms);
        assert_eq!((early.out_start_ms, early.in_start_ms, early.duration_ms), (220_000, 0, 12_000));
        // A quiet bar before a crescendo isn't a fading band. Nor can an
        // even softer pickup carry the bass on its own.
        let mut rising = a.clone();
        rising.outro_bars[2].level_db = 0.0;
        let mut soft = b.clone();
        soft.intro_bars[0].level_db = -22.0;
        for (out, inc) in [(&rising, &b), (&a, &soft)] {
            let mut ride = p.clone();
            moves::carry_break(&mut ride, out, inc, &dj());
            assert_eq!((ride.in_fade_end_ms, ride.bass_swap, ride.held_back), (p.in_fade_end_ms, p.bass_swap, p.held_back));
        }
        a.vocal_end_ms = 228_000;
        b.vocal_end_ms = 90_000;
        let mut sung = p.clone();
        moves::carry_break(&mut sung, &a, &b, &dj());
        assert_eq!((sung.in_fade_end_ms, sung.bass_swap), (p.in_fade_end_ms, p.bass_swap));
        assert!(sung.reverb.unwrap().fill_break);
    }

    #[test]
    fn a_vocal_pickup_before_the_first_downbeat_stays_whole() {
        let b = sung_bars(TrackAnalysis {
            vocal_start_ms: 150, vocal_end_ms: 200_000, beat_offset_ms: 520.0, intro_beat_offset_ms: 520.0,
            intro_end_ms: 16_520, drop_ms: 16_520, ..track(120.0)
        });
        for bpm in [120.0, 170.0] {
            let a = profiled(track(bpm), band);
            for s in [dj(), AutoMixSettings::default()] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                assert!(p.in_start_ms <= b.vocal_start_ms, "first word at 150, starts at {}: {}", p.in_start_ms, p.reason);
                check_skip(&p, &a, &b, 240_000);
            }
        }
    }

    #[test]
    fn notes_that_rub_are_moved_together() {
        let scale = |root: usize| -> Vec<f32> { (0..12).map(|i| if [0, 2, 4, 5, 7, 9, 11].contains(&((i + 12 - root) % 12)) { 1.0 } else { 0.1 }).collect() };
        let song = |root: usize| {
            let edge = Edge { harmony: scale(root), ..Edge::default() };
            TrackAnalysis { key_confidence: 0.0, tail: Some(edge.clone()), head: Some(edge), ..track(120.0) }
        };
        // C against F sharp, as far apart as two scales are: a semitone brings it to F or G, next to it.
        assert_eq!(key_shift(&song(0), &song(6)).map(i32::abs), Some(1));
        assert!(camelot_dist(&song(0), &song(6)).is_some() && camelot_dist(&song(0), &transposed(&song(6), key_shift(&song(0), &song(6)).unwrap())).is_none());
        // The same notes, or neighbours: nothing to move.
        assert_eq!((key_shift(&song(0), &song(0)), key_shift(&song(0), &song(7))), (None, None));
    }

    #[test]
    fn a_shared_chord_protects_the_last_voice_without_discarding_an_instrumental_blend() {
        let chord = Edge { harmony: (0..12).map(|i| if matches!(i, 0 | 4 | 7) { 1.0 } else { 0.1 }).collect(), ..Default::default() };
        let a = TrackAnalysis { tail: Some(chord.clone()), ..track(120.) };
        let b = TrackAnalysis { head: Some(chord), ..track(120.) };
        let p = blank(TransitionKind::BeatMatched, 230_000, 0, 10_000, String::new());
        assert!(!spoils_chord(&p, &a, &b, 1));
        let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 235_000, ..a };
        assert!(spoils_chord(&p, &a, &b, 1));
        assert!(!spoils_chord(&p, &a, &b, 0));
        assert!(!spoils_chord(&p, &a, &track(120.), 1));
        let a = TrackAnalysis { vocal_end_ms: 229_000, ..a };
        assert!(!spoils_chord(&p, &a, &b, 1));
    }

    #[test]
    fn a_key_change_finishes_before_the_first_line() {
        let a = profiled(track(120.0), band);
        let b = |vocal_start_ms| sung_bars(TrackAnalysis { key: camelot(6, false), vocal_start_ms, vocal_end_ms: 225_000, ..track(120.0) });
        let s = AutoMixSettings::default();
        let long = plan(Some(&a), Some(&b(90_000)), 240_000, 240_000, &s);
        let ramp = long.in_key.expect("instrumental intro has room for a key change").ramp_ms;
        let ends = long.in_start_ms + long.in_song_ms(long.duration_ms as f64) as i64;
        let first = ends + ramp / 2;
        let p = plan(Some(&a), Some(&b(first)), 240_000, 240_000, &s);
        assert!(p.kind.beat_matched(), "{}", p.reason);
        assert!(p.in_key.is_none_or(|k| p.in_start_ms as f64 + p.in_song_ms((p.duration_ms + k.ramp_ms) as f64) <= first as f64), "the key glides under the voice at {first}: {p:?}");
        let p = plan(Some(&a), Some(&b(40_000)), 240_000, 240_000, &dj());
        assert!(p.in_key.is_none_or(|k| p.in_start_ms as f64 + p.in_song_ms((p.duration_ms + k.ramp_ms) as f64) < 40_000.0));
    }

    #[test]
    fn dj_keeps_the_first_line_in_its_recorded_key() {
        let p = blank(TransitionKind::BeatMatched, 157_392, 355, 14_769, String::new());
        let mut b = TrackAnalysis { vocal_start_ms: 7_170, vocal_end_ms: 193_320, ..track(134.0) };
        let allowed = |b: &TrackAnalysis| key_returns(&p, -2.0, b, 193_320, MixStyle::Dj);
        assert_eq!(allowed(&b), None);
        b.vocal_start_ms = 60_000;
        assert!(allowed(&b).is_some());
        b.lufs = -12.0;
        let mut parts = vec![180; 1200];
        parts[935..945].fill(32);
        b.head = Some(Edge { parts, ..Default::default() });
        assert_eq!(allowed(&b), None, "the recorded voice precedes the timed lyric");
    }

    #[test]
    fn a_key_change_cannot_slide_through_a_synth_hook() {
        let mut p = blank(TransitionKind::BeatMatched, 230_000, 120, 8_000, String::new());
        let hook = |at| profiled(track(120.0), |i| BarProfile { voice: if i == at { 0.8 } else { 0.0 }, ..band(i) });
        // The pitch returns over bars 4 through 11. The lead can play
        // before or after that return at a steady pitch.
        assert!(!in_key(&mut p, 1, &hook(4), 240_000, MixStyle::ShortBlend));
        assert!(p.in_key.is_none());
        assert!(in_key(&mut p, 1, &hook(3), 240_000, MixStyle::ShortBlend));
        assert!(in_key(&mut p, 1, &hook(12), 240_000, MixStyle::ShortBlend));
    }

    #[test]
    fn a_key_change_finishes_before_the_next_mix() {
        let p = blank(TransitionKind::FilterRide, 228_000, 0, 12_000, String::new());
        let b = track(120.0);
        // A two-semitone glide ends at 44 s. The next mix can already need the ending at 36 s.
        assert_eq!(key_returns(&p, 2.0, &b, 54_000, MixStyle::ShortBlend), None);
        assert_eq!(key_returns(&p, 2.0, &b, 240_000, MixStyle::ShortBlend), Some(32_000));
    }

    #[test]
    fn the_bass_waits_for_the_incoming_kick() {
        let a = profiled(track(120.0), band);
        let b = profiled(TrackAnalysis { steady_intro_ms: 2120, ..track(120.0) }, |i| if i < 3 { BarProfile { low_db: -30.0, pulse: 0.1, ..band(i) } } else { band(i) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        let bass = p.bass_swap.expect("a bass swap");
        let kick = b.intro_bars[3].start_ms;
        let handed = p.in_start_ms as f64 + p.in_song_ms((bass.at_ms + bass.len_ms) as f64);
        assert!(handed >= kick as f64 - 1.0, "bass handed over at {handed}, kick at {kick}: {p:?}");
        assert!(handed <= b.intro_end_ms as f64 + 1.0, "with the landing: {}", p.reason);
    }

    #[test]
    fn a_checked_final_word_can_outlast_the_drum_stop() {
        use crate::types::VocalSpan;
        let mut a = TrackAnalysis { stop_ms: 236_000, ..track(120.0) };
        let vocals = vec![VocalSpan { start_ms: 10_000, end_ms: 14_000 }, VocalSpan { start_ms: 235_700, end_ms: 236_750 }];
        a.apply_vocals(crate::automix::VocalPhrases::Timed(vocals));
        let ending = Ending::of(&a, a.duration_ms);
        assert!(ending.leave(0.0) >= a.vocal_end_ms as f64, "{ending:?}");
        let b = track(170.0);
        for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, ..dj() }] {
            let p = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &s);
            assert!(p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "{p:?}");
        }
    }

    #[test]
    fn pre_roll_keeps_a_quiet_pickup_after_the_last_word() {
        use crate::types::VocalSpan;
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_200, ..track(120.0) });
        let mut b = sung_bars(TrackAnalysis { mixramp_start_ms: 5_000, ..track(175.0) });
        b.apply_vocals(crate::automix::VocalPhrases::Timed(vec![VocalSpan { start_ms: 550, end_ms: 960 }, VocalSpan { start_ms: 3_000, end_ms: 4_000 }]));
        let s = AutoMixSettings { filter_effects: false, beat_match: false, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(p.in_start_ms <= 550 && first >= a.vocal_end_ms, "first word at {first}: {p:?}");
        let middle = (p.in_fade_start_ms + p.in_fade_end_ms) / 2;
        assert!(p.out_start_ms + middle <= first, "first syllable buried under the fade: {p:?}");
        let filtered = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: true, ..s });
        let until = filtered.in_delay_ms + b.vocal_start_ms - filtered.in_start_ms;
        assert!(filtered.vocal_duck.is_none_or(|d| d.until_ms <= until), "first word still filtered: {filtered:?}");
    }

    #[test]
    fn save_a_sudden_instrumental_drop_for_after_the_last_refrain() {
        let a = TrackAnalysis { vocal_end_ms: 228_000, exit_ms: 232_000, ..track(120.0) };
        let mut b = TrackAnalysis {
            drop_ms: 16_000,
            intro_bars: bars(0.0, 2_000.0, 12, |i| if i < 8 { held_back(i) } else { band(i) }),
            ..track(120.0)
        };
        let mut m = blank(TransitionKind::BeatMatched, 204_000, 0, 36_000, String::new());
        m.bass_swap = Some(BassSwap { at_ms: 15_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
        assert_eq!(bars_under_drop(&m, &a, &b), 3.0);
        m.out_start_ms = 216_000;
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0);
        m.out_start_ms = 204_000;
        m.out_unsung_from_ms = Some(218_000);
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0);
        m.out_unsung_from_ms = None;
        b.intro_bars[7].level_db = -2.0;
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a steady groove can keep going");
    }

    #[test]
    fn let_a_quiet_guitar_take_over_during_the_ring_out() {
        let a = TrackAnalysis { vocal_end_ms: 228_000, ..track(120.0) };
        let mut b = TrackAnalysis {
            mixramp_start_ms: 4_800, intro_end_ms: 4_760, vocal_start_ms: 40_000, vocal_end_ms: 180_000,
            vocals: vec![crate::types::VocalSpan { start_ms: 40_000, end_ms: 46_000 }],
            head: Some(Edge { parts: vec![150; 4 * Edge::LEVELS], ..Edge::default() }),
            ..track(110.0)
        };
        let play = |b: &TrackAnalysis, until_ms| {
            let mut m = blank(TransitionKind::MixRampFade, 210_000, 100, 25_000, String::new());
            m.out_fade_start_ms = until_ms;
            m.vocal_duck = Some(VocalDuck { until_ms, release_ms: 1_200, db: -18.0, hz: 1_000.0 });
            bridge::quiet_intro(&mut m, &a, b, FOUR_MINUTES);
            m
        };
        let m = play(&b, 22_000);
        assert_eq!(m.in_start_ms, b.intro_end_ms);
        assert!(m.vocal_duck.is_none() && m.fader_ride.unwrap().window.end_ms == m.duration_ms);
        assert!(play(&b, 18_000).vocal_duck.is_some(), "the singer is still there");
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
        assert!(play(&b, 22_000).vocal_duck.is_some(), "keep the two kits apart");
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(150);
        b.vocal_start_ms = 25_000;
        assert_eq!(play(&b, 22_000).in_start_ms, 100, "do not pull the voice into the overlap");
    }

    #[test]
    fn let_a_long_instrumental_intro_wait_for_the_closing_refrain() {
        let mut a = TrackAnalysis {
            vocal_end_ms: 228_000, exit_ms: 232_000, ..track(120.0)
        };
        let mut b = TrackAnalysis {
            intro_end_ms: 24_000, vocal_start_ms: 42_000, vocal_end_ms: 185_000,
            intro_bars: bars(0.0, 2_000.0, 12, band), ..track(120.0)
        };
        let mut m = blank(TransitionKind::BeatMatched, 204_000, 0, 36_000, String::new());
        m.bass_swap = Some(BassSwap { at_ms: 7_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a grid can end mid-phrase on a recorded fade");
        a.vocals.push(crate::types::VocalSpan { start_ms: 210_000, end_ms: 228_000 });
        assert!(bars_under_drop(&m, &a, &b) > 0.0);
        b.intro_bars[5].low_db = -12.0;
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a single hit");
        b.intro_bars[5].low_db = 0.0;
        b.vocal_start_ms = 25_000;
        assert_eq!(bars_under_drop(&m, &a, &b), 0.0, "a verse needs the room");
    }

    #[test]
    fn a_drum_intro_carries_the_last_line_to_the_drop() {
        let a = TrackAnalysis {
            exit_ms: 230_120, silence_end_ms: 238_120, vocal_start_ms: 15_000, vocal_end_ms: 238_050,
            outro_beats: beats_at(180_000.0, 238_120.0, |_| 0.0), ..track(120.0)
        };
        let b = profiled(TrackAnalysis {
            drop_ms: 8_120, drop_runup_tonal_db: -8.0, vocal_start_ms: 8_200, vocal_end_ms: 180_000,
            intro_beats: beats_at(0.0, 60_000.0, |_| 0.0), ..track(120.0)
        }, band);
        let mix = |b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(&a), Some(b), 240_000, 240_000, s);
        for s in [dj(), AutoMixSettings::default()] {
            let p = mix(&b, &s);
            assert!(p.kind.beat_matched() && p.out_rates.is_empty() && p.in_loop.is_none(), "{p:?}");
            assert_eq!(p.out_start_ms + p.in_fade_end_ms, a.exit_ms);
            assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.silence_end_ms);
            assert_eq!(p.in_start_ms + p.duration_ms, b.drop_ms);
            assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms - MIN_FADE_MS);
            for unsafe_intro in [
                TrackAnalysis { vocal_start_ms: 3_000, ..b.clone() },
                TrackAnalysis { drop_runup_tonal_db: 0.0, ..b.clone() },
                TrackAnalysis { intro_beats: Vec::new(), ..b.clone() },
                loose(TrackAnalysis { intro_beats: beats_at(0.0, 4_200.0, |_| 0.0), ..b.clone() }),
            ] {
                assert!(!mix(&unsafe_intro, &s).sounds_same(&p));
            }
        }
    }

    #[test]
    fn a_quiet_reply_needs_room_only_without_word_timings() {
        let mut a = TrackAnalysis { vocal_start_ms: 8_000, vocal_end_ms: 230_000, exit_ms: 232_000, ..track(120.0) };
        let b = TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) };
        let first = |a: &TrackAnalysis| {
            let p = blank(TransitionKind::MixRampFade, 225_000, 100, 8_000, String::new());
            let p = shape_fade(p, Some(a), Some(&b), &dj(), true, 16_000);
            assert!(p.in_fade_end_ms > p.in_fade_start_ms && p.in_fade_end_ms <= p.out_fade_end_ms);
            p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms
        };
        assert_eq!(first(&a), 236_000);
        a.mixramp_end_ms = 233_000;
        assert_eq!(first(&a), 233_000);
        a.stop_ms = a.vocal_end_ms - 100;
        assert_eq!(first(&a), 230_000, "a ringing note after a stop gets no extra bar");
        a.stop_ms = 0;
        a.vocals.push(crate::types::VocalSpan { start_ms: 229_200, end_ms: 230_000 });
        assert_eq!(first(&a), 230_000);
    }

    #[test]
    fn a_delayed_intro_leaves_the_solo_singer_unfiltered() {
        let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 231_000, ..track(120.0) };
        let b = TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) };
        let p = blank(TransitionKind::MixRampFade, 225_000, 100, 11_000, String::new());
        let mut p = shape_fade(p, Some(&a), Some(&b), &dj(), true, 16_000);
        moves::dip_mids(&mut p, &dj());
        let dip = p.mid_dip.unwrap().window;
        assert!(p.in_delay_ms > 0 && dip.start_ms >= p.in_delay_ms);
        assert!(dip.start_ms >= p.vocal_duck.unwrap().until_ms);
        assert_eq!(dip.end_ms, p.out_fade_end_ms);
    }

    #[test]
    fn a_stop_does_not_snap_the_fader_shut_on_a_syllable() {
        let mut a = TrackAnalysis { stop_ms: 235_000, vocal_start_ms: 10_000, vocal_end_ms: 234_975, ..track(120.0) };
        let fade_end = |a: &TrackAnalysis| {
            let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
            let mut p = blank(TransitionKind::MixRampFade, 234_000, 0, 2_000, String::new());
            p.out_fade_start_ms = 975;
            play_out(&mut p, a, None, room, &AutoMixSettings::default());
            p.out_start_ms + p.out_fade_end_ms
        };
        assert_eq!(fade_end(&a), a.stop_ms + MIN_FADE_MS);
        a.mixramp_end_ms = a.stop_ms;
        assert_eq!(fade_end(&a), a.stop_ms);
    }

    #[test]
    fn only_the_instrumental_hook_steps_back_under_a_singer() {
        use crate::types::{VocalSpan, Window};
        let hook = profiled(track(120.0), |i| BarProfile { voice: 0.8, ..band(i) });
        let mut singer = track(120.0);
        singer.apply_vocals(crate::automix::VocalPhrases::Timed(vec![
            VocalSpan { start_ms: 1_120, end_ms: 3_120 },
            VocalSpan { start_ms: 231_000, end_ms: 231_700 },
            VocalSpan { start_ms: 233_000, end_ms: 235_000 },
        ]));
        let mut p = blank(TransitionKind::BeatMatched, 230_000, 120, 6_000, String::new());
        p.in_delay_ms = 1_000;
        moves::clear_lead(&mut p, &singer, &hook, &dj());
        let d = p.mid_dip.take().unwrap();
        assert!(d.incoming && !d.outgoing);
        assert_eq!(d.window, Window { start_ms: 3_000, end_ms: 5_000 });
        moves::clear_lead(&mut p, &hook, &singer, &dj());
        let d = p.mid_dip.take().unwrap();
        assert!(d.outgoing && !d.incoming);
        assert_eq!(d.window, Window { start_ms: 2_000, end_ms: 4_000 });
        moves::clear_lead(&mut p, &hook, &singer, &AutoMixSettings { filter_effects: false, ..dj() });
        assert!(p.mid_dip.is_none());
        moves::clear_lead(&mut p, &profiled(track(120.0), band), &singer, &dj());
        assert!(p.mid_dip.is_none());
    }

    #[test]
    fn both_sides_of_a_handoff_survive_the_faders_and_filters() {
        use crate::automix::eval::deck_level;
        use crate::types::VocalSpan;
        let a = TrackAnalysis { vocal_end_ms: 235_000, vocals: vec![VocalSpan { start_ms: 234_000, end_ms: 235_000 }], ..track(120.0) };
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 1_150, vocal_end_ms: 200_000, ..track(126.0) });
        let mut p = blank(TransitionKind::BeatMatched, 230_000, 100, 8_000, String::new());
        p.tempo_ratio = 1.05;
        p.in_delay_ms = 4_500;
        p.in_fade_start_ms = p.in_delay_ms;
        p.fade_curve = FadeCurve::SineSquared;
        p.out_fade_end_ms = 5_300;
        p.high_pass = Some(Sweep { start_ms: 0, end_ms: 5_000, from_hz: 40.0, to_hz: 2_000.0 });
        p.in_high_pass = Some(Sweep { start_ms: 6_000, end_ms: 8_000, from_hz: 2_400.0, to_hz: 40.0 });
        p.vocal_duck = Some(VocalDuck { until_ms: 7_000, release_ms: 500, db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
        voice_faders(&mut p, &a, &b, &dj());
        // Probe the last and first 200 ms at the mixer output, including
        // the delay and tempo change. A deck merely playing can be inaudible.
        let out = deck_level(&p, true);
        let inc = deck_level(&p, false);
        assert!(out[96..100].iter().all(|&g| g > 0.5), "{p:?}");
        assert!(inc[110..114].iter().all(|&g| g > 0.5), "{p:?}");
        assert_eq!((p.in_delay_ms, p.duration_ms), (4_500, 8_000));
    }

    #[test]
    fn a_final_reply_uses_the_overlap_left_after_a_solo_glide() {
        let a = sung_bars(TrackAnalysis { exit_ms: 231_000, vocal_end_ms: 231_050, ..track(120.0) });
        let b = track(120.0);
        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut p = blank(TransitionKind::BeatMatched, 222_000, 100, 9_500, String::new());
        p.in_delay_ms = 3_000;
        let mut slowing = p.clone();
        finish_line(&mut p, &a, &b, room);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, 235_000 + MIN_FADE_MS);
        assert!(p.duration_ms - p.in_delay_ms <= room.max_len);
        finish_line(&mut slowing, &a, &b, Room { slows: Some(232_000.0), ..room });
        assert_eq!(slowing.out_start_ms + slowing.out_fade_end_ms, 232_000);
    }

    #[test]
    fn a_timed_last_word_can_be_held_until_the_band_stops() {
        use crate::types::VocalSpan;
        // The last timestamp marks the start of the final sustained syllable.
        let last = 232_000;
        let mut a = track(120.0);
        a.vocal_end_ms = last;
        a.vocals = vec![VocalSpan { start_ms: 228_000, end_ms: last }];
        a.stop_ms = 234_000;
        let mut parts = vec![180; 4 * Edge::LEVELS];
        let at = parts.len() - ((a.duration_ms - last) / Edge::LEVEL_MS) as usize;
        parts[at - 1..at + 10].fill(32);
        a.tail = Some(Edge { parts, ..Edge::default() });

        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let end = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut p = blank(TransitionKind::BeatMatched, 224_000, 0, 8_000, String::new());
            finish_line(&mut p, a, b, room);
            p.out_start_ms + p.out_fade_end_ms
        };
        let mut b = track(120.0);
        assert_eq!(end(&a, &b), a.stop_ms + MIN_FADE_MS);
        b.vocal_start_ms = 9_000;
        b.vocal_end_ms = 18_000;
        b.vocals = vec![VocalSpan { start_ms: b.vocal_start_ms, end_ms: b.vocal_end_ms }];
        assert_eq!(end(&a, &b), last + MIN_FADE_MS, "keep the pickup clear");
        a.tail.as_mut().unwrap().parts[at + 1] = 180;
        assert_eq!(end(&a, &track(120.0)), last + MIN_FADE_MS, "a new sound after a rest");
    }

    #[test]
    fn a_quiet_reply_after_the_drums_keeps_the_dry_deck_open() {
        let mut a = sung_bars(TrackAnalysis {
            vocal_start_ms: 8_400, vocal_end_ms: 198_120, exit_ms: 200_764,
            mixramp_end_ms: 207_900, silence_end_ms: 212_300, duration_ms: 216_582,
            beat_offset_ms: 37.0, downbeat_phase: 2, ..track(110.0)
        });
        for bar in &mut a.outro_bars {
            if bar.start_ms > 204_000 { bar.level_db = -36.0; }
        }
        let s = AutoMixSettings { max_transition_s: 12.0, ..Default::default() };
        for bpm in [150.0, 173.0] {
            let p = plan(Some(&a), Some(&track(bpm)), a.duration_ms, 240_000, &s);
            assert!(faded_out(&p).1 >= 205_064.0, "{p:?}");
            assert!(p.duration_ms <= 12_000);
        }
    }

    #[test]
    fn a_voice_ringing_past_a_stop_gets_just_one_short_fade() {
        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut a = sung_bars(TrackAnalysis { stop_ms: 235_000, vocal_end_ms: 235_900, ..track(120.0) });
        let end = |a: &TrackAnalysis| {
            let mut p = blank(TransitionKind::BeatMatched, 230_000, 100, 8_000, String::new());
            play_out(&mut p, a, None, room, &dj());
            p.out_fade_end_ms
        };
        assert_eq!(end(&a), 5_000 + MIN_FADE_MS);
        a.mixramp_end_ms = 235_000;
        assert_eq!(end(&a), 5_000);
    }

    #[test]
    fn a_partial_bar_at_a_sung_stop_can_still_cover_a_pickup() {
        let a = profiled(TrackAnalysis { stop_ms: 235_000, vocal_end_ms: 234_900, ..track(120.0) }, |i| BarProfile { voice: 0.35, ..band(i) });
        let mut b = profiled(TrackAnalysis { vocal_start_ms: 400, vocal_end_ms: 4_000, ..track(120.0) }, |i| BarProfile { voice: 0.25, ..band(i) });
        let mut p = blank(TransitionKind::BeatMatched, 233_000, 100, 3_000, String::new());
        p.in_delay_ms = 1_000;
        assert!((moves::lead_overlap(&p, &a, &b) - 0.6).abs() < 0.01);
        b.vocals.push(crate::types::VocalSpan { start_ms: 400, end_ms: 600 });
        assert!((moves::lead_overlap(&p, &a, &b) - 0.2).abs() < 0.01);
        p.in_delay_ms = 1_600;
        assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0);
        // Ending a second early also avoids overlap, at the price of the last word.
        p.out_fade_end_ms = 900;
        let lost = sung_cut_s(&p, &a, MixStyle::ShortBlend);
        assert!(LOCKED_WORTH - word_cost(&a, &b, &p, lost, 0.0, MixStyle::ShortBlend) <= moves::FADE_WORTH);
    }

    #[test]
    fn alternating_words_in_a_sung_bar_leave_room() {
        use crate::types::VocalSpan;
        let sung = |start_ms, end_ms| VocalSpan { start_ms, end_ms };
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 230_000, vocal_end_ms: 233_000,
            vocals: vec![sung(230_000, 230_500), sung(232_500, 233_000)], ..track(120.0) });
        let mut b = sung_bars(TrackAnalysis { vocal_start_ms: 500, vocal_end_ms: 2_500,
            vocals: vec![sung(500, 2_500)], ..track(120.0) });
        let p = blank(TransitionKind::MixRampFade, 230_000, 0, 3_000, String::new());
        assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0);
        b.vocals[0].end_ms += 200;
        b.vocal_end_ms += 200;
        assert!((moves::lead_overlap(&p, &a, &b) - 0.2).abs() < 0.03);
        let cut = blank(TransitionKind::MixRampFade, 230_000, 0, 1_000, String::new());
        assert_eq!(sung_cut_s(&cut, &a, MixStyle::ShortBlend), 0.5);
        let partial = blank(TransitionKind::BeatMatched, 230_000, 0, 2_800, String::new());
        let lost = sung_cut_s(&partial, &a, MixStyle::ShortBlend);
        assert!(LOCKED_WORTH - word_cost(&a, &b, &partial, lost, 0.0, MixStyle::ShortBlend) <= moves::FADE_WORTH);
    }

    #[test]
    fn a_fade_brings_the_first_line_in_after_the_last() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_200, ..track(120.0) });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 1_100, vocal_end_ms: 200_000, ..track(175.0) });
        let s = AutoMixSettings { filter_effects: false, beat_match: false, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{p:?}");
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(first >= a.vocal_end_ms, "both sing for {} ms: {p:?}", a.vocal_end_ms - first);
        assert!(p.in_fade_end_ms > p.in_delay_ms && p.in_fade_end_ms <= p.out_fade_end_ms, "{p:?}");
    }

    #[test]
    fn a_quiet_head_cannot_undo_the_wait_for_the_last_word() {
        use crate::types::VocalSpan;
        let a = TrackAnalysis {
            vocal_start_ms: 236_000, vocal_end_ms: 237_800,
            vocals: vec![VocalSpan { start_ms: 236_000, end_ms: 237_800 }], ..track(120.0)
        };
        // The band comes in before the singer. Starting the quiet head
        // any earlier would still bring the first word in over the last.
        let b = TrackAnalysis {
            mixramp_start_ms: 2_000, vocal_start_ms: 3_100, vocal_end_ms: 4_900,
            vocals: vec![VocalSpan { start_ms: 3_100, end_ms: 4_900 }], ..track(175.0)
        };
        for filter_effects in [false, true] {
            let s = AutoMixSettings { filter_effects, beat_match: false, ..dj() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            // With its effects a DJ waits for the end and switches there.
            if !p.reason.starts_with("switch") {
                assert_eq!(p.in_start_ms, b.silence_start_ms);
                assert!(p.out_start_ms + p.in_delay_ms < a.vocal_end_ms);
            }
            assert_eq!(p.reason.starts_with("switch"), filter_effects, "{}", p.reason);
            assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{p:?}");
        }
    }

    #[test]
    fn a_slow_beat_is_not_a_reason_to_stack_two_timed_words() {
        use crate::types::VocalSpan;
        let line = |start_ms| {
            let end_ms = start_ms + 1_800;
            TrackAnalysis {
                vocal_start_ms: start_ms, vocal_end_ms: end_ms,
                vocals: vec![VocalSpan { start_ms, end_ms }], ..track(80.0)
            }
        };
        let (a, b) = (line(229_800), line(100));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.in_start_ms <= b.vocal_start_ms && sung_cut_s(&p, &a, MixStyle::ShortBlend) == 0.0);
        assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{p:?}");
    }

    #[test]
    fn a_hit_waits_for_the_last_syllable_of_an_unfinished_bar() {
        let at = 7_800;
        let mut head = Edge { levels: vec![26; Edge::LEVELS], ..Edge::default() };
        head.levels[..(at / Edge::LEVEL_MS) as usize].fill(72);
        let b = profiled(loose(TrackAnalysis {
            intro_end_ms: at, head: Some(head), ..track(160.0)
        }), |i| if i < 5 { BarProfile { level_db: -22.0, low_db: -22.0, ..band(i) } } else { band(i) });
        let mut sung = sung_bars(TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 239_500, silence_end_ms: 240_000,
            mixramp_end_ms: 239_700, ..track(80.0)
        });
        sung.outro_bars.push(BarProfile { start_ms: 237_120, voice: 1.0, ..band(0) });
        let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj());
        let hit = p.out_start_ms + p.in_delay_ms + at - p.in_start_ms;
        assert!((sung.vocal_end_ms..=240_500).contains(&hit), "first attack at {hit}: {p:?}");
    }

    #[test]
    fn the_first_word_waits_for_the_last_line() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 234_000, ..track(120.0) });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 9_000, vocal_end_ms: 200_000, ..track(170.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj_unmatched());
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(first >= a.vocal_end_ms, "both sing for {} ms: {p:?}", a.vocal_end_ms - first);
    }

    #[test]
    fn two_lead_vocals_trade_places_on_the_last_word() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 237_900, mixramp_end_ms: 238_200, ..track(120.0) });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..track(120.0) });
        for s in [dj_unmatched(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            let last = p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64);
            let first = p.wall_of_in_song((b.vocal_start_ms - p.in_start_ms) as f64).max(p.in_delay_ms as f64);
            assert!(last <= first + 500.0, "two leads overlap for {:.0} ms: {p:?}", last - first);
            assert!(p.in_start_ms <= b.vocal_start_ms && p.out_start_ms as f64 + p.out_held_ms() >= a.vocal_end_ms as f64, "lost a word: {p:?}");
        }
        // On one beat a DJ puts them over each other for a line at most, less where the words' times are known.
        let words = |from: i64, to: i64| vec![crate::types::VocalSpan { start_ms: from, end_ms: to }];
        let known = (TrackAnalysis { vocals: words(10_000, 237_900), ..a.clone() }, TrackAnalysis { vocals: words(120, 200_000), ..b.clone() });
        // Two bars more where it sings on past the phrase it is left at.
        for (a, b, most) in [(&a, &b, LOOSE_BOTH_S + 4.0), (&known.0, &known.1, LOOSE_WORDS_S)] {
            let p = plan(Some(a), Some(b), 240_000, 240_000, &dj());
            assert!(moves::lead_overlap(&p, a, b) <= most, "{}", p.reason);
        }
    }

    /// The incoming band comes in six bars into a quiet opening, off its four-bar lines and before any singing: the mix
    /// lands there, on the new section (DJ's longer run-ups may prefer a later phrase line).
    #[test]
    fn mixes_land_on_a_new_section() {
        let opening = |i: usize| if i < 6 { BarProfile { level_db: -12.0, low_db: -24.0, pulse: 0.0, ..band(i) } } else { BarProfile { change: if i == 6 { 1.0 } else { 0.0 }, ..band(i) } };
        let b = TrackAnalysis { intro_end_ms: 0, ..profiled(track(120.0), opening) };
        let a = profiled(track(120.0), band);
        let section = b.intro_bars[6].start_ms;
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        let lands = p.in_start_ms + p.in_song_ms(swap_at(&p) as f64).round() as i64;
        assert!(p.reason.contains("in on a new section") && (lands - section).abs() <= 2, "lands at {lands}, not {section}: {}", p.reason);
    }

    fn after(previous: TransitionKind) -> AutoMixSettings {
        AutoMixSettings { previous: Some(previous), ..dj_apart() }
    }

    /// The outgoing song is not sped up or slowed down past [`SUNG_STRETCH_PCT`] while it sings: tempos 19 % apart meet
    /// halfway out of an instrumental ending, not out of one that sings on through the glide.
    #[test]
    fn singing_is_not_stretched_far() {
        let b = track(152.5);
        let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &dj_apart());
        assert!(p.kind.beat_matched() && p.out_glide.is_some_and(|g| (g.to - 1.0).abs() * 100.0 > SUNG_STRETCH_PCT), "{}", p.reason);
        let (sung, _) = sung_until(0.5);
        let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj_apart());
        // Not that far for a clean mix; further than none at all.
        assert!(p.kind.beat_matched() && p.reason.contains("singing would be stretched"), "{}", p.reason);
        assert!(p.out_glide.is_some_and(|g| (g.to - 1.0).abs() * 100.0 <= LOOSE_STRETCH_PCT), "{p:?}");
        // Tempos 9 % apart, within the limit: the tempo bends over the end of an instrumental ending; under a voice
        // the mix keeps its length unbent, the incoming song easing back after it.
        let near = TrackAnalysis { steady_intro_ms: 1, ..track(140.0) };
        let bar = 4.0 * 60_000.0 / 128.0;
        let bent = plan(Some(&track(128.0)), Some(&near), 240_000, 240_000, &dj_apart());
        let p = plan(Some(&sung), Some(&near), 240_000, 240_000, &dj_apart());
        assert!(bent.kind.beat_matched() && bent.bend.is_some(), "{}", bent.reason);
        assert!(p.kind.beat_matched() && p.bend.is_none() && p.tempo_ramp_ms > 0 && locked_to(&p) - p.out_start_ms as f64 >= 8.0 * bar, "{p:?}");
    }

    /// A last line sung a bar or two into the closing breakdown is heard whole: the mix leaves after it, not at the
    /// breakdown's start. A fade that runs to the song's own end holds the voice to its last word.
    #[test]
    fn the_last_line_is_heard() {
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
        let exit = (end - 6.0 * bar) as i64;
        let vocal_end = exit + (1.5 * bar) as i64;
        let a = TrackAnalysis { exit_ms: exit, vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) };
        let far = TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..track(150.0) };
        for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
            let p = plan(Some(&a), Some(&far), 240_000, 240_000, &s);
            assert!(p.out_start_ms + p.duration_ms >= vocal_end, "{:?} ends before the last word: {}", s.style, p.reason);
        }
        // Its exit moved to the last word is no stop: the next song is not dropped in there as on a song that stops.
        let quiet_after = TrackAnalysis { silence_end_ms: (end - 2.0 * bar) as i64, mixramp_end_ms: (end - 2.0 * bar) as i64, ..a.clone() };
        let ending = Ending::of(&quiet_after, 240_000);
        assert!(ending.sung_into && ending.ring_out().is_none(), "{ending:?}");
        // Sung to half a second before its end: a fade to its end falls only after the last word.
        let to_end = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, silence_end_ms: 238_500, mixramp_end_ms: 238_400, ..track(128.0) };
        let off = AutoMixSettings { filter_effects: false, ..dj() };
        let p = plan(Some(&to_end), Some(&far), 240_000, 240_000, &off);
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        // At most the shortest fall over its end, not a bar of it.
        assert!(p.out_start_ms + p.out_fade_start_ms >= to_end.vocal_end_ms - MIN_FADE_MS, "falls over the last word: {p:?}");
    }

    /// A low-pass closing no lower than this leaves the outgoing song's body in.
    const MELT_GENTLE_HZ: f32 = 400.0;

    /// Tempos too far apart to lock: the short blend melts one into the other, the lows changing hands over a bar, its low-pass
    /// leaving the body in, and the outgoing singer done early in it.
    #[test]
    fn short_blend_melts_across_a_tempo_gap() {
        let beat: f64 = 60_000.0 / 128.0;
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
        let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        assert!(p.kind == TransitionKind::FilterRide && p.reason.contains("melt"), "{}", p.reason);
        let (lp, swap) = (p.low_pass.expect("A darkens"), p.bass_swap.expect("one bass at a time"));
        assert!(lp.to_hz > MELT_GENTLE_HZ && swap.len_ms as f64 >= 4.0 * beat - 1.0, "{p:?}");
        assert!(!sings_after(&a, p.out_start_ms as f64 + 0.3 * p.duration_ms as f64), "{p:?}");
    }

    /// The same for a DJ: the build-up of the next song comes up under the old one as far as it has no drums, and the old
    /// one is still heard as it hits. Each keeps its own tempo.
    #[test]
    fn a_dj_brings_a_build_up_in_under_the_old_song() {
        let a = profiled(track(128.0), band);
        let bar: f64 = 240_000.0 / 95.0;
        let hit = (120.0 + 12.0 * bar).round() as i64;
        let b = |drums_from: usize| profiled(TrackAnalysis { intro_end_ms: hit, drop_ms: hit, ..track(95.0) }, move |i| {
            let pulse = if i < drums_from { 0.0 } else { 1.0 };
            if i < 12 { BarProfile { level_db: -7.0, low_db: -18.0, pulse, ..band(i) } } else { band(i) }
        });
        let p = switched(&a, &b(12));
        assert!(p.reason.contains("of its opening under the old song") && p.tempo_ratio == 1.0 && p.out_glide.is_none(), "{}", p.reason);
        check_skip(&p, &a, &b(12), 240_000);
        let lands = (p.in_delay_ms + hit - p.in_start_ms) as f64;
        assert!(p.in_delay_ms as f64 <= lands - 0.9 * bar && p.bass_swap.is_some_and(|s| (lands - s.at_ms as f64).abs() < 500.0), "{p:?}");
        assert!(p.out_fade_end_ms as f64 >= lands, "both are heard there: {p:?}");
        // Drums in the build-up: nothing of it under the other song's.
        let p = switched(&a, &b(0));
        assert!((p.in_start_ms - hit).abs() <= 60, "{p:?}");
        // The short blend leaves far tempos to a fade.
        assert!(!plan(Some(&a), Some(&b(12)), 240_000, 240_000, &AutoMixSettings::default()).reason.starts_with("switch"));
    }

    #[test]
    fn rounding_a_glide_at_the_end_of_the_grid_keeps_the_same_fade() {
        let intro = track(124.8);
        let verse = TrackAnalysis { vocal_start_ms: 8_000, vocal_end_ms: 16_000, ..intro.clone() };
        let s = AutoMixSettings { filter_effects: false, ..dj() };
        let mix = |end, grid, body, b: &TrackAnalysis| {
            let a = TrackAnalysis {
                duration_ms: end, silence_end_ms: end, mixramp_end_ms: body, outro_grid_to_ms: grid, ..track(120.0)
            };
            let room = Room::new(Some(&a), Some(b), end, b.duration_ms, &s);
            let mut p = blank(TransitionKind::BeatMatched, 219_280, 0, 18_000, String::new());
            p.out_glide = Some(Glide { window: crate::types::Window { start_ms: 0, end_ms: 4_000 }, to: 1.04 });
            (p.out_fade_start_ms, p.out_fade_end_ms) = (14_000, 18_000);
            play_out(&mut p, &a, Some(b), room, &s);
            let beats = warp::Kept::of(&a, b);
            finish_matched(&mut p, &a, b, room, &s, Known { beats: &beats, ear: None });
            p
        };
        // At this speed the extra millisecond of audio takes 0.96 ms to play.
        for end in [240_000, 240_001] {
            let p = mix(end, end, end, &verse);
            assert_eq!(p.out_tail, None);
            assert_eq!(p.out_fade_end_ms, end - 220_000);
            // Once the band has fallen away, the remaining chord
            // can still support an instrumental but must yield to a voice.
            assert_eq!(mix(end, end, 237_500, &intro).out_tail, None);
            let under = mix(end, end, 237_500, &verse);
            assert_eq!(under.out_fade_end_ms, 18_000);
            assert_eq!(under.out_tail.unwrap().end_ms, p.out_fade_end_ms);
        }
        assert!(mix(240_001, 239_500, 240_001, &intro).out_tail.is_some(), "the beats really do part before the end");
    }

    #[test]
    fn a_last_fill_can_give_way_to_strings_after_the_grid_ends() {
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[..250].fill(30);
        parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(30);
        let mut a = profiled(TrackAnalysis {
            tail: Some(Edge { parts, ..Edge::default() }), outro_grid_to_ms: 230_000, ..track(120.0)
        }, band);
        let b = track(128.0);
        let p = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
        let holds = |a: &TrackAnalysis| beats_hold(&p, a, &warp::Kept::of(a, &b));
        assert_eq!(moves::drums_end(&a), Some(230_000));
        assert_eq!(holds(&a), a.silence_end_ms);
        a.vocal_end_ms = 236_000;
        assert_eq!(holds(&a), 230_000, "a returning singer");
        a.vocal_end_ms = 0;
        a.outro_beats.push(crate::types::Beat { at_ms: 232_500, sure: true, downbeat: false });
        assert_eq!(holds(&a), 230_000, "a measured beat past the last fill");
        a.outro_beats.clear();
        a.tail.as_mut().unwrap().parts[280..Edge::LEVELS].fill(30);
        assert_eq!(holds(&a), 230_000, "the drums start again");
    }

    // These records cannot share one beat. There are exactly three
    // or six bars of the old groove under the new four-bar build.
    fn distant_drop(bpm: f64, drums: u8) -> (TrackAnalysis, TrackAnalysis) {
        let edge = |level| {
            let mut parts = vec![120; Edge::LEVELS * 4];
            parts[..Edge::LEVELS].fill(level);
            parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(32);
            Some(Edge { parts, levels: vec![26; Edge::LEVELS], mids: vec![30; Edge::LEVELS], ..Edge::default() })
        };
        let a = profiled(TrackAnalysis { tail: edge(24), ..track(bpm) }, band);
        let b = profiled(TrackAnalysis { head: edge(drums), drop_ms: 16_120, ..track(120.0) },
            |i| if i < 8 { held_back(i) } else { band(i) });
        (a, b)
    }

    #[test]
    fn three_beats_to_four_need_real_attacks_and_a_repeating_instrumental() {
        use crate::types::Beat;
        let (mut a, mut b) = distant_drop(160.0, 24);
        a.vocal_end_ms = 236_000;
        a.stop_ms = 238_000;
        a.outro_beats = (0..=20).map(|i| Beat { at_ms: 230_500 + i * 375, downbeat: i % 4 == 0, sure: i < 20 }).collect();
        b.vocal_start_ms = 24_000;
        b.vocal_end_ms = 160_000;
        b.intro_beats = (0..=32).map(|i| Beat { at_ms: 120 + i * 500, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_bars = (0..10).map(|i| BarProfile {
            start_ms: 120 + i * 2_000, low_db: -1.0, repeat1: Some(0.8), pulse: 0.9, change: if i == 8 { 0.9 } else { 0.1 },
            ..BarProfile::default()
        }).collect();
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::across_tempos(a, b, FOUR_MINUTES, &dj());
        let p = play(&a, &b).unwrap();
        assert_eq!(hits_at(&p, b.drop_ms), a.stop_ms);
        assert_eq!(hits_at(&p, 10_120), a.stop_ms - 16 * 375);
        assert_eq!(p.in_ratio_at(p.duration_ms as f64), 1.0);
        check_skip(&p, &a, &b, a.duration_ms);
        a.outro_beats[8].sure = false;
        assert!(play(&a, &b).is_none());
        a.outro_beats[8].sure = true;
        b.intro_bars[1].voice = 0.8;
        assert!(play(&a, &b).is_none());
        b.intro_bars[1].voice = 0.0;
        b.intro_beats[26].at_ms += 90;
        assert!(play(&a, &b).is_none());
    }

    #[test]
    fn distant_tempos_meet_on_the_drop_without_bending_the_old_song() {
        for bpm in [90.0, 183.0] {
            let (a, b) = distant_drop(bpm, 80);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind == TransitionKind::EchoOut && p.echo.is_some(), "{}", p.reason);
            let hand = p.takeover_ms.unwrap() as f64;
            let at = |t| p.out_start_ms as f64 + p.wall_of_in_song((t - p.in_start_ms) as f64);
            assert!(on_downbeat(&a, at(8_120)) && on_downbeat(&a, at(b.drop_ms)), "{p:?}");
            assert!((p.in_start_ms as f64 + p.in_song_ms(hand) - b.drop_ms as f64).abs() <= 1.5);
            assert!(p.bass_swap.unwrap().at_ms < p.out_fade_end_ms && (p.out_fade_end_ms as f64) < hand);
            assert!(p.held_back.is_none() && p.out_ratio_at(hand) == 1.0);
            assert_eq!(p.in_ratio_at(60_000.0), 1.0);
            assert_eq!(p.tempo_ramp_ms > 0, bpm != 90.0);
            check_skip(&p, &a, &b, a.duration_ms);
        }
    }

    #[test]
    fn distant_tempos_give_a_fill_room_but_never_skip_an_earlier_word() {
        let (a, mut b) = distant_drop(180.0, 35);
        let play = |b: &TrackAnalysis| moves::across_tempos(&a, b, FOUR_MINUTES, &dj());
        let p = play(&b).unwrap();
        assert_eq!(p.in_start_ms, 11_870, "two bars and half a beat for the entrance");
        assert_eq!(p.in_fade_start_ms, p.in_delay_ms);
        assert!(p.held_back.is_some_and(|h| h.part == crate::types::Part::Drums && h.at_ms == p.out_fade_end_ms));
        assert_eq!(hits_at(&p, b.drop_ms), p.out_start_ms + p.takeover_ms.unwrap());
        check_skip(&p, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 50..][..6].fill(24);
        assert!(play(&b).is_none(), "a pickup under the closed fader");
        b.vocal_start_ms = 10_000;
        b.vocal_end_ms = 45_000;
        let p = play(&b).unwrap();
        assert!(p.in_start_ms < b.vocal_start_ms && p.held_back.is_none());
        b.vocal_start_ms = 500;
        assert!(play(&b).is_none(), "a different first line");
    }

    #[test]
    fn distant_tempos_answer_a_sung_bar_that_the_lyrics_missed() {
        let (mut a, b) = distant_drop(90.0, 80);
        let long = moves::across_tempos(&a, &b, FOUR_MINUTES, &dj()).unwrap();
        let word = long.out_start_ms + long.takeover_ms.unwrap() - 8_000;
        let at = ((word - 180_000) / Edge::LEVEL_MS) as usize;
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + at..][..11].fill(24);
        let reply = moves::across_tempos(&a, &b, FOUR_MINUTES, &dj()).unwrap();
        assert!(reply.out_start_ms >= word + 2_200);
        assert!(reply.in_start_ms > long.in_start_ms && reply.held_back.is_none());
        assert_eq!(hits_at(&reply, b.drop_ms), hits_at(&long, b.drop_ms));
    }

    #[test]
    fn distant_tempos_let_the_roll_introduce_a_voice_but_keep_the_groove_under_sparse_claps() {
        let (a, mut b) = distant_drop(180.0, 35);
        b.vocal_start_ms = 15_200;
        b.vocal_end_ms = 45_000;
        let n = Edge::LEVELS;
        b.head.as_mut().unwrap().parts[3 * n + 76..][..6].fill(24);
        let play = |b: &TrackAnalysis, previous| moves::across_tempos(&a, b, FOUR_MINUTES, &AutoMixSettings { previous, ..dj() });
        let call = play(&b, None).unwrap();
        assert_eq!(call.kind, TransitionKind::FilterOut);
        assert!(call.echo.is_none() && call.held_back.is_none());
        assert!(call.in_start_ms >= b.drop_ms - 2_500);
        assert!(hits_at(&call, b.vocal_start_ms) > call.out_start_ms + call.in_fade_end_ms);
        assert_eq!(hits_at(&call, b.drop_ms), call.out_start_ms + call.takeover_ms.unwrap());
        assert!(play(&b, Some(call.kind)).is_none());
        let h = b.head.as_mut().unwrap();
        h.parts[3 * n + 53..][..5].fill(24);
        assert!(play(&b, None).is_none(), "a line in the part we would skip");

        b.vocal_start_ms = 15_880;
        let h = b.head.as_mut().unwrap();
        h.parts[3 * n..3 * n + 79].fill(100);
        h.parts[2 * n..3 * n].fill(80);
        h.parts[..n].fill(100);
        for i in (0..n).step_by(5) { h.parts[i] = 24; }
        let claps = play(&b, None).unwrap();
        assert!(claps.held_back.is_some_and(|h| h.part == crate::types::Part::Drums && h.at_ms < claps.out_fade_start_ms));
        assert!(claps.out_fade_end_ms + 250 > claps.takeover_ms.unwrap());
        assert_eq!(hits_at(&claps, b.drop_ms), claps.out_start_ms + claps.takeover_ms.unwrap());
        check_skip(&claps, &a, &b, a.duration_ms);
    }

    #[test]
    fn distant_tempos_can_use_a_repeated_sample_but_not_just_a_repeated_beat() {
        let (mut a, mut b) = distant_drop(180.0, 60);
        b.vocal_start_ms = 120;
        b.vocal_end_ms = 28_000;
        let n = Edge::LEVELS;
        let head = b.head.as_mut().unwrap();
        for i in 1..81 {
            let v = 25 + ((i % 40) % 7) as u8 * 4;
            head.mids[i] = v;
            head.parts[3 * n + i] = v;
        }
        let pick = |a: &TrackAnalysis, b: &TrackAnalysis, part_singers| {
            moves::across_tempos(a, b, FOUR_MINUTES, &AutoMixSettings { part_singers, ..dj() })
        };
        let m = pick(&a, &b, false).unwrap();
        assert_eq!(hits_at(&m, b.drop_ms), m.out_start_ms + m.takeover_ms.unwrap());
        assert!(m.fader_ride.is_some_and(|r| r.db < 0.0 && !r.outgoing && r.window.end_ms < m.out_fade_start_ms));
        let voice = &mut a.tail.as_mut().unwrap().parts[3 * n..];
        voice[((m.out_start_ms - 180_000) / Edge::LEVEL_MS + 5) as usize..].fill(24);
        let plain = pick(&a, &b, false).unwrap();
        assert!(plain.out_unsung_from_ms.is_none());
        let offered = pick(&a, &b, true).unwrap();
        if can_hold_singers() {
            let rest = offered.out_unsung_from_ms.unwrap();
            assert!(rest > m.out_start_ms && rest <= m.out_start_ms + m.in_delay_ms);
            assert_eq!(offered.in_start_ms, plain.in_start_ms);
            assert_eq!(offered.bass_swap, plain.bass_swap);
            assert!(offered.out_eq.unwrap().mid.unwrap().db > plain.out_eq.unwrap().mid.unwrap().db);
        }
        // A much quieter hum can move behind the sample using just
        // EQ. The fallback and the prepared mix keep the same drums.
        a.tail.as_mut().unwrap().parts[..n].fill(12);
        let drums = pick(&a, &b, true).unwrap();
        assert!(drums.out_unsung_from_ms.is_none());
        assert!(drums.sounds_same(&pick(&a, &b, false).unwrap()));
        assert_eq!(drums.in_start_ms, plain.in_start_ms);
        assert_eq!(drums.takeover_ms, plain.takeover_ms);
        assert!(drums.echo.unwrap().wet_db < plain.echo.unwrap().wet_db);
        assert!(drums.out_eq.unwrap().high.unwrap().window.end_ms < plain.out_eq.unwrap().high.unwrap().window.end_ms);
        // The last bar becomes a pickup in its own right only if
        // the drums actually stop and the old band still has a hit.
        let last = drums.out_start_ms + drums.takeover_ms.unwrap() - 1_333;
        a.outro_beats.push(crate::types::Beat { at_ms: last, sure: true, downbeat: true });
        b.head.as_mut().unwrap().parts[61..81].fill(20);
        assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms);
        b.head.as_mut().unwrap().parts[71..81].fill(90);
        assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms, "no rest to open in");
        for i in [23, 63] {
            b.head.as_mut().unwrap().parts[3 * n + i..][..3].fill(70);
        }
        let call = pick(&a, &b, true).unwrap();
        assert_eq!(call.tempo_ratio, 1.0);
        assert_eq!(hits_at(&call, b.drop_ms - 3_000), last);
        assert_eq!(call.out_start_ms + call.in_fade_end_ms, last - 125);
        assert!(call.out_start_ms + call.out_fade_end_ms < last + 250);
        assert!(call.out_tail.is_none() && call.fader_ride.is_none());
        assert!(call.sounds_same(&pick(&a, &b, false).unwrap()));
        check_skip(&call, &a, &b, a.duration_ms);
        a.outro_beats[0].sure = false;
        assert_eq!(pick(&a, &b, true).unwrap().in_start_ms, plain.in_start_ms);
        b.head.as_mut().unwrap().parts[3 * n + 78] = 100;
        assert!(pick(&a, &b, true).is_none(), "a different last syllable");
        let head = b.head.as_mut().unwrap();
        head.parts[3 * n..].fill(100);
        assert!(pick(&a, &b, true).is_none(), "no evidence of the singer");
    }

    #[test]
    fn only_a_repeated_sample_can_answer_a_word_over_the_last_hit() {
        use crate::types::Beat;
        let (mut a, mut b) = distant_drop(120.0, 60);
        let n = Edge::LEVELS;
        a.vocal_end_ms = 236_120;
        a.silence_end_ms = 238_300;
        a.outro_beats = vec![Beat { at_ms: 236_120, downbeat: true, sure: true }];
        a.outro_bars = vec![
            BarProfile { start_ms: 234_120, ..band(0) },
            BarProfile { start_ms: 236_120, voice: 0.75, pulse: 0.25, ..band(1) },
        ];
        let tail = a.tail.as_mut().unwrap();
        tail.parts[281..n].fill(180);
        tail.parts[3 * n + 280..3 * n + 283].fill(24);
        b.vocal_start_ms = 120;
        b.vocal_end_ms = 28_000;
        b.intro_beats = vec![Beat { at_ms: 8_120, downbeat: true, sure: true }];
        let head = b.head.as_mut().unwrap();
        for i in 1..81 {
            let v = 25 + ((i % 40) % 7) as u8 * 4;
            head.mids[i] = v;
            head.parts[3 * n + i] = v;
        }
        let s = dj();
        let mut wash = blank(TransitionKind::ReverbWash, 234_620, 0, 6_000, String::new());
        wash.in_delay_ms = 700;
        wash.out_fade_start_ms = 2_000;
        wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
        let answer = play(&a, &b).unwrap();
        assert!(answer.in_start_ms < 8_120 && answer.in_start_ms > 8_000);
        assert!(answer.in_fade_end_ms <= answer.in_delay_ms + 8_120 - answer.in_start_ms);
        assert!(hits_at(&answer, 8_120) >= 237_120);
        check_skip(&answer, &a, &b, a.duration_ms);
        a.tail.as_mut().unwrap().parts[3 * n + 287] = 18;
        assert!(play(&a, &b).is_none(), "a second word is still audible");
        a.tail.as_mut().unwrap().parts[3 * n + 287] = 120;
        b.head.as_mut().unwrap().mids[50] = 120;
        assert!(play(&a, &b).is_none(), "a different first phrase");
    }

    #[test]
    fn distant_tempos_need_a_real_drop_a_steady_bar_and_the_settings_for_it() {
        let (a, mut b) = distant_drop(93.0, 80);
        let play = |a: &TrackAnalysis, b: &TrackAnalysis, s: AutoMixSettings| moves::across_tempos(a, b, FOUR_MINUTES, &s);
        assert!(play(&a, &b, dj()).is_some());
        for settings in [
            AutoMixSettings::default(), dj_unmatched(), AutoMixSettings { keep_pitch: false, ..dj() },
            AutoMixSettings { bass_swap: false, ..dj() }, AutoMixSettings { filter_effects: false, ..dj() },
            AutoMixSettings { previous: Some(TransitionKind::EchoOut), ..dj() },
            AutoMixSettings { max_tempo_change_pct: 2.0, ..dj() },
        ] {
            assert!(play(&a, &b, settings).is_none());
        }
        assert!(moves::across_tempos(&a, &b, Room { max_len: 4_000, ..FOUR_MINUTES }, &dj()).is_none());
        assert!(play(&TrackAnalysis { vocal_end_ms: 237_000, ..a.clone() }, &b, dj()).is_none());
        assert!(play(&TrackAnalysis { beats_per_bar: 3, ..a.clone() }, &b, dj()).is_none());
        assert!(play(&TrackAnalysis { outro_grid_to_ms: 225_000, ..a.clone() }, &b, dj()).is_none());
        b.intro_bars[8].low_db = -12.0;
        assert!(play(&a, &b, dj()).is_none());
    }

    /// A pickup ends in a snare roll. Keep the opening riff and the roll together, at
    /// native tempo. Another drummer playing through the opening rules that out.
    #[test]
    fn a_fill_is_not_four_bars_of_drums() {
        let a = profiled(TrackAnalysis {
            tail: Some(Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() }), ..track(95.0)
        }, band);
        let drop = 8_120;
        let intro = |drums_from: usize, pulses: bool| {
            let mut parts = vec![180; 4 * Edge::LEVELS];
            parts[drums_from..Edge::LEVELS].fill(28);
            let mut levels = vec![36; Edge::LEVELS];
            if pulses {
                levels[..30].as_chunks_mut::<5>().0.iter_mut().for_each(|x| x[..2].fill(70));
            }
            let head = Some(Edge { levels, parts, ..Edge::default() });
            profiled(TrackAnalysis { head, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, |i| if i < 4 { held_back(i) } else { band(i) })
        };
        let s = dj();
        let with_pickup = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s)).into_iter()
            .map(|m| m.plan).find(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000));
        let p = with_pickup(&intro(36, false)).expect("the fill leads into the hit");
        assert!(p.in_fade_end_ms < 7_000 && p.tempo_ratio == 1.0 && p.out_glide.is_none(), "{p:?}");
        assert!(on_downbeat(&a, hits_at(&p, drop) as f64));
        assert!(with_pickup(&intro(0, false)).is_none());
        assert!(with_pickup(&intro(36, true)).is_none(), "a pulsing intro fights the old tempo");
        let b = intro(36, false);
        let mut pair = unmatched(&a, &b, &s);
        pair.room.max_len = 11_000;
        let short = moves::segues(&pair).into_iter().map(|m| m.plan).find(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000)).unwrap();
        assert!(short.out_fade_end_ms <= short.duration_ms && short.duration_ms <= pair.room.max_len, "{short:?}");

        // The last drum bar can give way to the guitar. Leave the snare
        // pickup at the new tempo alone, with only the room still up.
        let mut fading = a.clone();
        fading.tail.as_mut().unwrap().parts[..Edge::LEVELS - 24].fill(28);
        let mut b = b;
        b.head.as_mut().unwrap().levels[..40].fill(44);
        let pickup = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &s)).into_iter()
            .map(|m| m.plan).filter(|p| p.in_start_ms < 200 && p.bass_swap.is_some_and(|x| x.at_ms > 7_000));
        let p = pickup(&fading).find(|p| p.out_fade_end_ms == 6_000).expect("a full bar for the fill");
        assert!(p.low_pass.unwrap().start_ms < p.out_fade_start_ms);
        assert!(p.reverb.unwrap().send.end_ms < p.out_fade_end_ms);
        let lift = p.fader_ride.unwrap();
        assert!(!lift.outgoing && lift.db > 0.0 && lift.window.end_ms < 8_000);
        assert_eq!(p.tempo_ratio, 1.0);

        fading.vocal_end_ms = p.out_start_ms + 6_000;
        let p = pickup(&fading).find(|p| (p.out_start_ms + 6_000 - fading.vocal_end_ms).abs() < 800).expect("a last line over the riff");
        assert!(p.out_start_ms + p.out_fade_start_ms >= fading.vocal_end_ms - 320);
        assert!(p.out_fade_end_ms >= 8_000);
    }

    #[test]
    fn a_long_riser_leaves_the_first_line_audible_over_the_closing_drums() {
        use crate::types::{FaderRide, NoiseSweep, Window};
        let n = Edge::LEVELS;
        let mut a = TrackAnalysis { tail: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }), ..track(120.0) };
        let mut b = TrackAnalysis {
            vocal_start_ms: 6_100, vocal_end_ms: 120_000,
            head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }), ..track(120.0)
        };
        b.head.as_mut().unwrap().parts[3 * n + 31..].fill(24);
        let mut m = blank(TransitionKind::BeatMatched, 216_000, 6_000, 24_000, "a riser into it".into());
        m.bass_swap = Some(BassSwap { at_ms: 19_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
        m.in_delay_ms = 8_000;
        m.in_fade_start_ms = 8_000;
        m.in_fade_end_ms = 14_000;
        m.out_fade_start_ms = 20_000;
        m.out_fade_end_ms = 24_000;
        m.high_pass = Some(Sweep { start_ms: 16_000, end_ms: 20_000, from_hz: 40.0, to_hz: 300.0 });
        m.low_pass = Some(low_pass(20_000, 24_000, 800.0));
        m.noise = Some(NoiseSweep { window: Window { start_ms: 16_000, end_ms: 20_000 }, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        m.fader_ride = Some(FaderRide { window: Window { start_ms: 17_000, end_ms: 19_500 }, db: -9.0, outgoing: false, approach: None });
        let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut answer = m.clone();
            bridge::open_verse(&mut answer, a, b, a.duration_ms);
            answer
        };
        let answer = play(&m, &a, &b);
        assert_eq!(hits_at(&answer, b.vocal_start_ms), hits_at(&m, b.vocal_start_ms));
        assert_eq!(answer.in_fade_end_ms, 8_100);
        assert_eq!(answer.bass_swap, m.bass_swap);
        assert!(answer.noise.is_none() && answer.out_eq.is_some());
        assert_eq!(answer.out_fade_end_ms, 20_000);
        check_skip(&answer, &a, &b, a.duration_ms);
        // A vocal figure can repeat through what the timed lyrics call
        // an instrumental intro. Don't run the riser over its last pass.
        let motif = TrackAnalysis { vocal_start_ms: 18_000, drop_ms: 18_000, ..b.clone() };
        let build = TransitionPlan { out_fade_start_ms: 20_500, ..m.clone() };
        let verse = play(&build, &a, &motif);
        assert!(verse.noise.is_none() && verse.out_eq.is_some());
        assert!(verse.in_fade_end_ms <= build.in_delay_ms + Edge::LEVEL_MS);
        assert_eq!(verse.out_fade_end_ms, build.out_fade_end_ms);
        assert!(verse.fader_ride.unwrap().db > build.fader_ride.unwrap().db);
        let layered = TransitionPlan { out_eq: answer.out_eq, ..build };
        assert!(play(&layered, &a, &motif).sounds_same(&layered));
        // A wordless refrain starts again on that same downbeat.
        // The instrumental pickup can cover a breath just before it.
        let mut hum = a.clone();
        hum.vocals.push(crate::types::VocalSpan { start_ms: 205_000, end_ms: 208_000 });
        let riff = TrackAnalysis {
            intro_bars: vec![BarProfile { start_ms: 120, low_db: -24.0, level_db: -8.0, ..Default::default() }],
            ..b.clone()
        };
        hum.tail.as_mut().unwrap().parts[3 * n + 211..3 * n + 235].fill(20);
        assert!(play(&m, &hum, &riff).sounds_same(&m), "the hum never takes a breath");
        hum.tail.as_mut().unwrap().parts[3 * n + 217..3 * n + 219].fill(180);
        let early = play(&m, &hum, &riff);
        assert_eq!(early.in_start_ms, 120);
        assert_eq!(hits_at(&early, riff.vocal_start_ms), hits_at(&m, riff.vocal_start_ms));
        assert!(early.out_fade_end_ms < m.in_delay_ms && early.in_fade_end_ms < early.out_fade_end_ms);
        check_skip(&early, &hum, &riff, a.duration_ms);
        hum.silence_end_ms += 1_000;
        assert!(play(&m, &hum, &riff).sounds_same(&m), "too much music after the breath");
        m.out_start_ms -= 14_000;
        let long = play(&m, &a, &b);
        assert_eq!(long.in_fade_end_ms, 8_100);
        assert_eq!(long.out_fade_end_ms, m.out_fade_end_ms);
        check_skip(&long, &a, &b, a.duration_ms);
        a.tail.as_mut().unwrap().parts[..2 * n].fill(16);
        let drums = play(&m, &a, &b);
        assert!(drums.out_eq.unwrap().mid.unwrap().db < long.out_eq.unwrap().mid.unwrap().db);
        assert_eq!(drums.bass_swap, long.bass_swap);
        a.vocal_end_ms = 211_000;
        assert!(play(&m, &a, &b).sounds_same(&m), "the lead is still singing");
        a.vocal_end_ms = 0;
        a.tail.as_mut().unwrap().parts[3 * n + 150..3 * n + 160].fill(22);
        assert!(play(&m, &a, &b).sounds_same(&m), "the hum carries on past the timed words");
        a.tail.as_mut().unwrap().parts[3 * n..].fill(180);
        b.head.as_mut().unwrap().parts[3 * n..].fill(180);
        assert!(play(&m, &a, &b).sounds_same(&m), "timings alone cannot establish the opening");
    }

    #[test]
    fn a_double_time_fill_clears_the_slower_first_line_without_shortening_the_song() {
        use crate::types::{FaderRide, NoiseSweep, Window};
        let a = track(180.0);
        let mut b = TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 180_000, drop_ms: 11_000,
            head: Some(Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() }), ..track(90.0)
        };
        let mut m = blank(TransitionKind::BeatMatched, 216_000, 0, 22_000, "a riser into it".into());
        m.bass_swap = Some(BassSwap { at_ms: 8_000, len_ms: 400, cut_hz: BASS_CUT_HZ });
        m.out_fade_start_ms = 16_000;
        m.high_pass = Some(Sweep { start_ms: 7_000, end_ms: 11_000, from_hz: 40.0, to_hz: 300.0 });
        m.low_pass = Some(low_pass(11_000, 22_000, 800.0));
        m.noise = Some(NoiseSweep { window: Window { start_ms: 7_000, end_ms: 11_000 }, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        m.fader_ride = Some(FaderRide { window: Window { start_ms: 7_500, end_ms: 8_400 }, db: 4.0, outgoing: false, approach: None });
        let mut mixed = m.clone();
        bridge::clear_riser(&mut mixed, &a, &b, a.duration_ms, DJ_DRIFT_LIMIT);
        assert!(mixed.noise.is_none() && mixed.reverb.is_some());
        assert!(mixed.out_eq.unwrap().high.unwrap().window.end_ms <= b.vocal_start_ms);
        assert_eq!(mixed.bass_swap, m.bass_swap);
        assert_eq!(mixed.duration_ms, m.duration_ms);
        check_skip(&mixed, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(20);
        let mut full = m.clone();
        bridge::clear_riser(&mut full, &a, &b, a.duration_ms, DJ_DRIFT_LIMIT);
        assert!(full.sounds_same(&m), "the opening already has its own drummer");
    }

    #[test]
    fn let_a_spoken_tag_land_before_the_verse() {
        use crate::types::{Beat, VocalSpan};
        let n = Edge::LEVELS;
        let mut a = track(120.0);
        a.tail = Some(Edge { parts: vec![24; 4 * n], ..Edge::default() });
        let mut b = TrackAnalysis {
            vocal_start_ms: 6_100, vocal_end_ms: 190_000,
            vocals: vec![VocalSpan { start_ms: 6_100, end_ms: 8_100 }, VocalSpan { start_ms: 11_100, end_ms: 190_000 }],
            intro_beats: vec![Beat { at_ms: 100, downbeat: true, sure: true }],
            head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }),
            ..track(130.0)
        };
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(32);
        b.head.as_mut().unwrap().parts[3 * n + 30..][..9].fill(24);
        let mut wash = blank(TransitionKind::ReverbWash, 228_000, 8_100, 8_000, String::new());
        wash.in_fade_end_ms = 3_000;
        wash.bass_swap = Some(BassSwap { at_ms: 3_000, len_ms: 500, cut_hz: BASS_CUT_HZ });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &dj()), b);
        let m = play(&a, &b).unwrap();
        assert_eq!(hits_at(&m, b.vocal_start_ms), 231_500);
        assert_eq!(m.in_start_ms, b.silence_start_ms);
        assert!(m.in_fade_end_ms < b.vocal_start_ms - m.in_start_ms);
        check_skip(&m, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(180);
        assert!(play(&a, &b).is_none(), "silence cannot carry the intro");
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(32);
        // The last two beats of the outgoing song before the call.
        let hit = n - ((a.duration_ms - hits_at(&m, b.vocal_start_ms)) / Edge::LEVEL_MS) as usize;
        let last = hit - 6..hit;
        a.tail.as_mut().unwrap().parts[last.clone()].fill(180);
        assert!(play(&a, &b).is_none(), "the last guitar chord needs room");
        a.tail.as_mut().unwrap().parts[last].fill(24);
        a.tail.as_mut().unwrap().parts[n..2 * n].fill(180);
        assert!(play(&a, &b).is_none(), "a drum fill without bass leaves the pickup exposed");
        a.tail.as_mut().unwrap().parts[n..2 * n].fill(24);
        a.stop_ms = 231_500;
        assert!(play(&a, &b).is_none(), "a hard stop would strand the tag without its groove");
        a.stop_ms = 0;
        a.vocal_end_ms = 231_500;
        assert!(play(&a, &b).is_none(), "the old singer still has the floor");
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[..n].fill(24);
        assert!(play(&a, &b).is_none(), "do not run two kits at different speeds");
    }

    #[test]
    fn a_fading_hook_can_leave_two_beats_for_the_next_singer() {
        use crate::types::{Beat, VocalSpan};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[275..].fill(70);
        tail.parts[..n].fill(20);
        let mut a = TrackAnalysis {
            exit_ms: 230_000, tail: Some(tail), vocal_end_ms: 229_800,
            vocals: vec![VocalSpan { start_ms: 226_000, end_ms: 229_800 }],
            outro_beats: (0..=2).map(|i| Beat { at_ms: 230_000 + i * 500, sure: true, downbeat: i == 0 }).collect(),
            outro_bars: vec![
                BarProfile { start_ms: 228_000, repeat4: Some(0.9), ..Default::default() },
                BarProfile { start_ms: 230_000, ..Default::default() },
            ], ..track(120.0)
        };
        let mut b = TrackAnalysis {
            vocal_start_ms: 900, vocal_end_ms: 220_000, drop_ms: 18_000,
            head: Some(Edge { parts: vec![180; 4 * n], ..Edge::default() }),
            intro_beats: vec![Beat { at_ms: 2_000, downbeat: true, sure: true }],
            intro_bars: vec![BarProfile { start_ms: 2_000, level_db: -7.0, low_db: -14.0, voice: 0.9, ..Default::default() }],
            ..track(120.0)
        };
        let s = dj();
        let mut wash = blank(TransitionKind::ReverbWash, 231_500, 300, 6_000, String::new());
        wash.in_delay_ms = 2_000;
        wash.in_fade_end_ms = 3_600;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
        let answer = play(&a, &b).unwrap();
        let drums = answer.out_loop.unwrap();
        assert_eq!((answer.out_start_ms + drums.at_ms, drums.ms), (230_000, 1_000));
        assert!(answer.in_fade_end_ms < answer.in_delay_ms + b.vocal_start_ms);
        check_skip(&answer, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[..n].fill(24);
        assert!(play(&a, &b).is_none(), "the next drummer is already playing");
        b.head.as_mut().unwrap().parts[..n].fill(180);
        a.tail.as_mut().unwrap().parts[3 * n + 254] = 18;
        assert!(play(&a, &b).is_none(), "a stray syllable would repeat on every pass");
    }

    #[test]
    fn a_count_in_survives_the_last_instrumental_fill() {
        use crate::types::{Beat, VocalSpan};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[276..].fill(60);
        let mut a = TrackAnalysis {
            exit_ms: 232_000, tail: Some(tail),
            vocals: vec![VocalSpan { start_ms: 225_000, end_ms: 229_000 }],
            outro_beats: vec![Beat { at_ms: 230_000, downbeat: true, sure: true }], ..track(120.0)
        };
        let b = TrackAnalysis {
            vocal_start_ms: 800, vocal_end_ms: 190_000, drop_ms: 6_200,
            intro_beats: vec![Beat { at_ms: 200, downbeat: true, sure: true }], ..track(80.0)
        };
        let s = dj();
        let wash = blank(TransitionKind::ReverbWash, a.exit_ms, b.drop_ms, 5_000, String::new());
        let play = |a: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, &b, &s), &b);
        let answer = play(&a).unwrap();
        assert_eq!(answer.in_start_ms, 0);
        assert_eq!(hits_at(&answer, 200), 230_000);
        assert!(answer.out_fade_end_ms < answer.in_delay_ms + b.vocal_start_ms);
        check_skip(&answer, &a, &b, a.duration_ms);
        a.vocals.push(VocalSpan { start_ms: 230_100, end_ms: 234_000 });
        assert!(play(&a).is_none(), "the singer returns over the fill");
    }

    #[test]
    fn a_final_chant_echoes_only_into_an_empty_pickup() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[275..].fill(70);
        tail.parts[3 * n + 250] = 18;
        let mut a = TrackAnalysis {
            exit_ms: 230_000, tail: Some(tail), vocal_end_ms: 230_000,
            outro_beats: vec![Beat { at_ms: 230_000, sure: true, downbeat: true }], ..track(120.0)
        };
        let mut b = TrackAnalysis {
            vocal_start_ms: 4_000, vocal_end_ms: 170_000,
            intro_beats: vec![Beat { at_ms: 1_200, downbeat: true, sure: true }], ..track(150.0)
        };
        let s = dj();
        let mut wash = blank(TransitionKind::ReverbWash, a.exit_ms, 0, 9_000, String::new());
        wash.in_delay_ms = 2_000;
        wash.out_fade_end_ms = 8_000;
        wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 8_000, from_hz: 20.0, to_hz: 300.0 });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &s), b);
        let answer = play(&a, &b).unwrap();
        let echo = answer.echo.unwrap();
        assert_eq!(echo.delay_ms, 400);
        assert!(echo.send.unwrap().end_ms < answer.in_delay_ms);
        assert!(answer.out_fade_end_ms < answer.in_delay_ms + 1_200);
        check_skip(&answer, &a, &b, a.duration_ms);
        b.vocal_start_ms = 1_200;
        assert!(play(&a, &b).is_none());
        b.vocal_start_ms = 4_000;
        a.tail.as_mut().unwrap().parts[3 * n + 252] = 18;
        assert!(play(&a, &b).is_none(), "a longer line is still in progress");
        // Measured, the pickup is as empty as it is marked, until a wordless call comes in with it.
        a.tail.as_mut().unwrap().parts[3 * n + 252] = 180;
        (a.lufs, b.lufs) = (-11.0, -11.0);
        b.head = Some(Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() });
        assert_eq!(play(&a, &b), Some(answer), "nobody sings over the repeats");
        b.head.as_mut().unwrap().parts[3 * n..3 * n + 3].fill(24);
        assert!(play(&a, &b).is_none(), "the loudest repeat covers the call");
    }

    /// The accent sent across two tempos is a hit or a whole word of the old song.
    #[test]
    fn distant_tempos_do_not_repeat_half_a_word() {
        for (drums, back) in [(80, None), (35, Some(4.1))] {
            let (a, b) = distant_drop(180.0, drums);
            let play = |a: &TrackAnalysis| moves::across_tempos(a, &b, FOUR_MINUTES, &dj()).unwrap();
            let p = play(&a);
            let send = p.echo.unwrap().send.unwrap();
            if let Some(beats) = back { assert_eq!(send.start_ms, p.takeover_ms.unwrap() - (beats * 500.0) as i64); }
            // From `lead` blocks before the send opens.
            let sung = |lead: i64, blocks: usize| {
                let mut a = a.clone();
                let from = (p.out_start_ms + send.start_ms - 180_000) / Edge::LEVEL_MS - lead;
                a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + from as usize..][..blocks].fill(24);
                play(&a)
            };
            let long = sung(4, 12);
            assert_eq!((long.out_start_ms, long.in_start_ms, long.takeover_ms), (p.out_start_ms, p.in_start_ms, p.takeover_ms), "the same meeting");
            assert!(long.echo.is_none(), "a line cut at both ends: {long:?}");
            let ends = sung(4, 5).echo.unwrap().send.unwrap();
            assert!(ends.start_ms > send.start_ms && ends.end_ms == send.end_ms, "the end of a word: {ends:?}");
            let early = sung(8, 5);
            assert_eq!(early, p, "over before the send opens");
        }
    }

    #[test]
    fn a_quiet_pickup_can_reach_the_last_strike_but_a_voice_cannot() {
        use crate::types::{Beat, Reverb, Window};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[..n].fill(22);
        let a = TrackAnalysis {
            stop_ms: 238_200, vocal_end_ms: 237_400, tail: Some(tail),
            outro_beats: (0..4).map(|i| Beat { at_ms: 237_000 + i * 400, sure: true, downbeat: i == 0 }).collect(),
            ..track(150.0)
        };
        let mut head = Edge { levels: vec![54; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[20] = 18;
        let mut b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 9_000, vocal_end_ms: 180_000,
            intro_beats: vec![Beat { at_ms: 4_140, sure: true, downbeat: true }], ..track(120.0)
        };
        let mut wash = blank(TransitionKind::ReverbWash, 237_000, 4_120, 6_000, String::new());
        wash.in_delay_ms = 1_580;
        wash.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 1_600 }, wet_db: 0.0, decay_s: 9.0, low_cut_hz: 250.0,
            freeze_ms: 0, phrase_db: None, landing_db: None, fill_break: false,
        });
        let play = |b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(&a, b, &dj()), b);
        let reply = play(&b).unwrap();
        assert_eq!(hits_at(&reply, 4_140), a.stop_ms);
        assert!(reply.out_start_ms + reply.out_fade_start_ms >= a.vocal_end_ms);
        assert!(reply.in_fade_end_ms < reply.in_delay_ms + 4_140);
        check_skip(&reply, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[3 * n + 4] = 18;
        assert!(play(&b).is_none(), "a pickup missing from the lyrics");
    }

    fn last_kit() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let strike = |at_ms| Beat { at_ms, downbeat: true, sure: true };
        let mut tail = Edge { levels: vec![20; n], parts: vec![160; 4 * n], ..Edge::default() };
        tail.parts[..281].fill(22);
        tail.levels[286..].fill(64);
        let a = TrackAnalysis { outro_beats: vec![strike(236_000)], tail: Some(tail), ..track(120.0) };
        let mut head = Edge { levels: vec![22; n], parts: vec![160; 4 * n], ..Edge::default() };
        head.parts[..n].fill(22);
        let b = TrackAnalysis {
            vocal_start_ms: 20_000, vocal_end_ms: 180_000, intro_beats: vec![strike(4_000)], head: Some(head), ..track(120.0)
        };
        let mut m = blank(TransitionKind::ReverbWash, 235_000, 3_950, 5_000, String::new());
        m.in_delay_ms = 1_950;
        m.in_fade_end_ms = 2_000;
        m.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 3_000, from_hz: 20.0, to_hz: 300.0 });
        m.bass_swap = Some(BassSwap { at_ms: 1_750, len_ms: 250, cut_hz: 180.0 });
        (m, a, b)
    }

    #[test]
    fn bring_the_first_line_over_the_groove_before_two_quiet_bars() {
        let (mut old, mut a, mut b) = last_kit();
        a.outro_bars = bars(212_120., 2_000., 12, |i| if (4..6).contains(&i) { held_back(i) } else { band(i) });
        b.silence_start_ms = 0;
        b.vocal_start_ms = 7_000;
        b.intro_end_ms = 8_000;
        b.intro_beats[0].at_ms = b.intro_end_ms;
        b.drop_ms = 18_000;
        let hit = (b.intro_end_ms / Edge::LEVEL_MS) as usize;
        let first = (b.vocal_start_ms / Edge::LEVEL_MS) as usize;
        let head = b.head.as_mut().unwrap();
        head.parts[..Edge::LEVELS].fill(160);
        head.parts[3 * Edge::LEVELS + first..].fill(22);
        old.in_start_ms = b.drop_ms;
        old.out_start_ms = 232_000;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&old, &unmatched(a, b, &dj()), b);
        let m = play(&a, &b).expect("the old cue missed the entire first line");
        assert_eq!(hits_at(&m, b.intro_end_ms), a.outro_bars[4].start_ms);
        assert_eq!(m.in_start_ms, 0);
        assert!(m.in_fade_end_ms < b.vocal_start_ms);
        assert_eq!(swap_at(&m), b.intro_end_ms);
        check_skip(&m, &a, &b, a.duration_ms);
        a.vocal_end_ms = 221_000;
        assert!(play(&a, &b).is_none(), "keep the final line");
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[..hit].fill(22);
        assert!(play(&a, &b).is_none(), "two kits at different speeds");
        b.head.as_mut().unwrap().parts[..hit].fill(160);
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
        assert!(play(&a, &b).is_none(), "no voice to carry the break");
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + first..].fill(22);
        a.outro_bars[5] = BarProfile { start_ms: 222_120, ..band(5) };
        assert!(play(&a, &b).is_none(), "only a short dip");
    }

    #[test]
    fn answer_the_sustained_last_note_instead_of_losing_the_refrain() {
        let (_, mut a, mut b) = last_kit();
        let n = Edge::LEVELS;
        a.outro_beats[0].at_ms = 230_000;
        a.exit_ms = 230_010;
        a.vocal_end_ms = 234_500;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[250..n].fill(160);
        tail.parts[3 * n + 220..3 * n + 253].fill(20);
        tail.levels[255..].fill(50);
        b.intro_end_ms = 6_000;
        let mut old = blank(TransitionKind::BeatMatched, 216_000, 0, 20_000, String::new());
        old.out_unsung_from_ms = Some(218_000);
        let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| moves::after_last_note(m, a, b, FOUR_MINUTES, &dj());
        let reply = play(&old, &a, &b).unwrap();
        let land = hits_at(&reply, b.intro_end_ms);
        assert!(reply.out_unsung_from_ms.is_none() && land > a.exit_ms);
        assert!(reply.out_start_ms + reply.out_fade_start_ms > a.exit_ms);
        assert_eq!(land, reply.out_start_ms + swap_at(&reply));
        check_skip(&reply, &a, &b, a.duration_ms);

        a.tail.as_mut().unwrap().parts[3 * n + 268..3 * n + 272].fill(28);
        let later = play(&old, &a, &b).unwrap();
        assert!(hits_at(&later, b.intro_end_ms) >= 235_100, "leave the quiet answer clear of the incoming band");
        let entry = swap_at(&later);
        let mid = later.in_eq.unwrap().mid.unwrap();
        assert!(mid.db < 0.0 && mid.window.start_ms < entry && mid.window.end_ms > entry);

        b.intro_bars = bars(100.0, 1_400.0, 9, |i| if i < 8 { held_back(i) } else { band(i) });
        let drop = play(&old, &a, &b).unwrap();
        assert_eq!(drop.in_start_ms, b.intro_bars[2].start_ms);
        assert_eq!(drop.in_start_ms + swap_at(&drop), b.intro_bars[8].start_ms);
        assert!(drop.fader_ride.unwrap().db < 0.0);
        assert!(drop.reverb.is_none(), "a full drum track already carries the gap");
        let mut soft = b.clone();
        let head = soft.head.as_mut().unwrap();
        head.parts[..n].fill(160);
        head.parts[2 * n..3 * n].fill(34);
        let rise = play(&old, &a, &soft).unwrap();
        assert_eq!(hits_at(&rise, b.intro_bars[8].start_ms), hits_at(&drop, b.intro_bars[8].start_ms));
        assert!(rise.in_fade_end_ms < drop.in_fade_end_ms);
        let lift = rise.fader_ride.unwrap();
        assert!(lift.db > 0.0 && lift.window.end_ms < swap_at(&rise));
        let room = rise.reverb.unwrap();
        assert!(rise.out_start_ms + room.send.end_ms < 233_600, "don't echo the returning voice");

        // The riff swells over the last three blocks of the reply.
        let mut swell = soft.clone();
        let reply_end = (b.intro_bars[8].start_ms - 500) as usize / Edge::LEVEL_MS as usize;
        let end = 2 * n + reply_end;
        swell.head.as_mut().unwrap().parts[end - 3..end].fill(16);
        let ducked = play(&old, &a, &swell).unwrap();
        let ride = ducked.fader_ride.unwrap();
        assert!(ride.db < 0.0 && ride.approach.is_some());
        assert!(ride.window.start_ms < swap_at(&ducked) && ride.window.end_ms > swap_at(&ducked));
        assert_eq!(hits_at(&ducked, b.intro_bars[8].start_ms), hits_at(&rise, b.intro_bars[8].start_ms));
        soft.head.as_mut().unwrap().parts[3 * n..].fill(22);
        assert!(play(&old, &a, &soft).is_none_or(|m| m.reverb.is_none()), "the next singer would cover the reply");
        b.intro_bars.clear();
        let short = Room { max_len: 3_000, ..FOUR_MINUTES };
        assert!(moves::after_last_note(&old, &a, &b, short, &dj()).is_none());
        old.out_unsung_from_ms = None;
        assert!(play(&old, &a, &b).is_none(), "the original handoff keeps the refrain");
        b.vocal_start_ms = 3_500;
        b.head.as_mut().unwrap().parts[3 * n + 17..].fill(18);
        old.in_start_ms = 8_000;
        let lifted = play(&old, &a, &b).unwrap();
        assert!(lifted.in_start_ms + lifted.in_fade_end_ms < b.vocal_start_ms);
        assert!(hits_at(&lifted, b.vocal_start_ms) >= 235_100);
        a.tail.as_mut().unwrap().parts[258..265].fill(18);
        assert!(play(&old, &a, &b).is_none(), "the old kit keeps playing");
    }

    fn ringing_chord() -> (TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let (_, mut a, mut b) = last_kit();
        a.outro_beats[0].at_ms = 219_000;
        a.stop_ms = a.silence_end_ms;
        a.vocal_end_ms = 224_000;
        let tail = a.tail.as_mut().unwrap();
        tail.mids = vec![24; n];
        tail.levels.fill(22);
        tail.parts[200..].fill(160);
        tail.parts[3 * n + 195..3 * n + 220].fill(20);
        b.vocal_start_ms = 18_000;
        let head = b.head.as_mut().unwrap();
        head.levels[..90].fill(34);
        head.parts[..n].fill(160);
        head.parts[3 * n + 90..].fill(22);
        (a, b)
    }

    #[test]
    fn release_a_ringing_chord_under_the_new_pickup() {
        let (mut a, mut b) = ringing_chord();
        let play = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), a.duration_ms, b.duration_ms, s);
        let m = play(&a, &b, &dj());
        assert_eq!(m.kind, TransitionKind::FilterRide);
        assert!(m.reverb.is_none() && m.low_pass.is_some());
        assert!(m.out_start_ms + m.in_fade_end_ms <= a.vocal_end_ms);
        assert!(m.out_start_ms + m.out_fade_end_ms >= a.vocal_end_ms);
        assert!(hits_at(&m, b.vocal_start_ms) > a.vocal_end_ms);
        assert!(m.fader_ride.is_some_and(|r| r.db > 0.0 && !r.outgoing));
        check_skip(&m, &a, &b, a.duration_ms);
        let short = play(&a, &b, &AutoMixSettings { max_transition_s: 6.0, ..dj() });
        assert!(short.duration_ms <= 6_000);
        assert!(play(&a, &b, &AutoMixSettings { filter_effects: false, ..dj() }).low_pass.is_none());
        b.head.as_mut().unwrap().levels.fill(16);
        assert!(play(&a, &b, &dj()).fader_ride.is_none(), "the pickup is already loud");
        let ring = |a: &TrackAnalysis| moves::after_ring(a, &b, unmatched(a, &b, &dj()).room, &dj());
        assert!(ring(&a).is_some());
        let n = Edge::LEVELS;
        for part in [ear::DRUMS, ear::BASS, ear::VOICE] {
            let sound = part * n + 230..part * n + 260;
            a.tail.as_mut().unwrap().parts[sound.clone()].fill(22);
            assert!(ring(&a).is_none(), "the ending still has part {part}");
            a.tail.as_mut().unwrap().parts[sound].fill(160);
        }
        a.outro_beats[0].at_ms = 230_000;
        assert!(ring(&a).is_none(), "the song still has a beat");
    }

    #[test]
    fn a_ringing_chord_should_not_hand_off_to_a_rest_before_the_drop() {
        let (a, mut b) = ringing_chord();
        b.drop_ms = 12_000;
        let head = b.head.as_mut().unwrap();
        head.levels.fill(22);
        head.parts[..Edge::LEVELS].fill(22);
        let ring = |b: &TrackAnalysis| moves::after_ring(&a, b, unmatched(&a, b, &dj()).room, &dj());
        assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms);
        // The first bar sounds full, but the next bars drop out.
        b.head.as_mut().unwrap().levels[21..56].fill(84);
        let q = ring(&b).unwrap();
        assert_eq!(q.in_start_ms, 10_000);
        assert_eq!(hits_at(&q, b.drop_ms), a.vocal_end_ms);
        b.vocal_start_ms = 9_000;
        assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms, "keep a sung pickup before the drop");
        b.vocal_start_ms = 0;
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
        b.drop_ms = 24_000;
        assert_eq!(ring(&b).unwrap().in_start_ms, b.silence_start_ms, "keep the original cue for a distant drop");
    }

    #[test]
    fn a_sung_pickup_opens_before_the_ringing_chord_lets_go() {
        let (a, mut b) = ringing_chord();
        b.vocal_start_ms = 390;
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 2..].fill(20);
        let m = plan(Some(&a), Some(&b), a.duration_ms, b.duration_ms, &dj());
        assert_eq!(m.kind, TransitionKind::FilterRide);
        assert_eq!(m.out_start_ms + m.in_delay_ms, a.vocal_end_ms - 500);
        assert!(m.out_start_ms + m.in_fade_end_ms <= hits_at(&m, b.vocal_start_ms));
        check_skip(&m, &a, &b, a.duration_ms);
    }

    fn sustained_note() -> (TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let (_, mut a, b) = last_kit();
        (a.mixramp_end_ms, a.exit_ms, a.vocal_end_ms) = (226_000, 236_000, 207_000);
        a.tail.as_mut().unwrap().parts[3 * n + 180..3 * n + 280].fill(22);
        (a, b)
    }

    #[test]
    fn let_a_singer_answer_a_held_note_on_the_following_beat() {
        let n = Edge::LEVELS;
        let (mut a, mut b) = sustained_note();
        b.intro_bars = bars(0.0, 2_000.0, 8, |_| BarProfile { pulse: 0.0, ..band(0) });
        b.vocal_start_ms = 550;
        b.head.as_mut().unwrap().parts[3 * n + 2..3 * n + 8].fill(20);
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::reverb_wash(&unmatched(a, b, &dj())).unwrap().plan;
        let answer = play(&a, &b);
        assert_eq!(hits_at(&answer, b.vocal_start_ms), a.exit_ms + 500);
        assert!(answer.out_start_ms + answer.out_fade_end_ms > a.exit_ms);
        assert!(answer.in_fade_end_ms <= a.exit_ms + 500 - answer.out_start_ms);
        check_skip(&answer, &a, &b, a.duration_ms);
        a.outro_beats[0].sure = false;
        assert!(hits_at(&play(&a, &b), b.vocal_start_ms) < a.exit_ms);
        a.outro_beats[0].sure = true;
        a.tail.as_mut().unwrap().parts[3 * n + 284..3 * n + 288].fill(22);
        assert!(hits_at(&play(&a, &b), b.vocal_start_ms) < a.exit_ms);
    }

    #[test]
    fn let_a_sustained_note_meet_the_opening_swell_after_the_timed_lyrics_end() {
        let n = Edge::LEVELS;
        let (mut a, mut b) = sustained_note();
        let head = b.head.as_mut().unwrap();
        head.levels[..82].fill(52);
        head.levels[82..].fill(14);
        head.parts[..n].fill(160);
        b.vocal_start_ms = 35_000;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis, max_len| {
            let settings = dj();
            let mut pair = unmatched(a, b, &settings);
            pair.room.max_len = max_len;
            moves::rise(&pair).unwrap().plan
        };
        let swell = play(&a, &b, 40_000);
        assert_eq!(hits_at(&swell, 16_400), a.exit_ms);
        assert!(swell.out_start_ms + swell.out_fade_end_ms > a.exit_ms);
        check_skip(&swell, &a, &b, a.duration_ms);
        let short = play(&a, &b, 12_000);
        assert!(short.duration_ms <= 12_000);
        b.head.as_mut().unwrap().parts[3 * n + 50..3 * n + 60].fill(20);
        assert_eq!(play(&a, &b, 40_000), short, "a voice in the opening");
        b.head.as_mut().unwrap().parts[3 * n..].fill(160);
        a.tail.as_mut().unwrap().parts[3 * n..].fill(160);
        assert_eq!(play(&a, &b, 40_000), short, "no held note");
    }

    #[test]
    fn answer_the_last_real_drum_and_give_a_shout_one_beat() {
        let n = Edge::LEVELS;
        let (m, mut a, mut b) = last_kit();
        let reply = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
        let drum = reply(&a, &b).unwrap();
        assert_eq!(hits_at(&drum, 4_000), 236_000);
        check_skip(&drum, &a, &b, a.duration_ms);
        a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 283].fill(22);
        assert_eq!(hits_at(&reply(&a, &b).unwrap(), 4_000), 236_000, "a kick alone fits under the last word");
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(22);
        let after = reply(&a, &b).unwrap();
        assert_eq!(hits_at(&after, 4_000), 236_500);
        a.tail.as_mut().unwrap().parts[285..290].fill(22);
        assert!(reply(&a, &b).is_none(), "the kit comes back");
    }

    #[test]
    fn keep_the_short_vocal_call_attached_to_the_drop() {
        let n = Edge::LEVELS;
        let (mut m, mut a, mut b) = last_kit();
        a.outro_beats.clear();
        (b.drop_ms, b.vocal_start_ms) = (4_000, 3_100);
        b.head.as_mut().unwrap().parts[3 * n + 15..3 * n + 20].fill(22);
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 3_000;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
        let before = play(&a, &b).expect("carry the call over the instrumental");
        assert_eq!(hits_at(&before, b.drop_ms), hits_at(&m, b.drop_ms));
        assert!(before.in_start_ms + before.in_fade_end_ms - before.in_delay_ms <= b.vocal_start_ms);
        check_skip(&before, &a, &b, a.duration_ms);

        a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 285].fill(22);
        let after = play(&a, &b).expect("let the last singer finish before the call");
        assert!(hits_at(&after, b.vocal_start_ms) >= hits_at(&m, b.drop_ms));
        assert_eq!(hits_at(&after, b.drop_ms) - hits_at(&m, b.drop_ms), 1_000);
        check_skip(&after, &a, &b, a.duration_ms);

        b.head.as_mut().unwrap().parts[n + 14..n + 19].fill(22);
        assert!(play(&a, &b).is_none(), "two bass lines would overlap");
        b.head.as_mut().unwrap().parts[n + 14..n + 19].fill(160);
        b.head.as_mut().unwrap().parts[3 * n..].fill(160);
        assert!(play(&a, &b).is_none(), "no measured call at the cue");
    }

    #[test]
    fn a_light_drum_fill_can_introduce_a_call_under_a_held_note() {
        let n = Edge::LEVELS;
        let (mut m, mut a, mut b) = last_kit();
        a.bpm = 80.0;
        a.tail.as_mut().unwrap().parts[3 * n + 280..3 * n + 288].fill(22);
        (b.drop_ms, b.vocal_start_ms) = (6_000, 5_000);
        b.intro_beats[0].at_ms = b.drop_ms;
        b.head.as_mut().unwrap().parts[3 * n + 25..3 * n + 30].fill(22);
        m.in_start_ms = 5_950;
        let reply = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
        let fill = reply(&b).unwrap();
        assert_eq!(hits_at(&fill, b.drop_ms), 239_000);
        assert!(fill.in_fade_end_ms < b.vocal_start_ms - fill.in_start_ms);
        check_skip(&fill, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[n + 15..n + 25].fill(22);
        assert!(reply(&b).is_none(), "two bass lines would overlap");
    }

    #[test]
    fn the_last_two_instrumental_bars_can_land_the_drop_on_the_guitar_hit() {
        use crate::types::Beat;
        let (mut m, a, mut b) = last_kit();
        m.out_start_ms -= 1_000;
        m.in_start_ms = 0;
        b.drop_ms = 12_000;
        b.intro_end_ms = b.drop_ms;
        b.intro_beats = [8_000, 12_000].map(|at_ms| Beat { at_ms, downbeat: true, sure: true }).to_vec();
        let reply = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
        let riff = reply(&b).unwrap();
        assert_eq!((riff.in_start_ms, hits_at(&riff, b.drop_ms)), (8_000, 236_000));
        check_skip(&riff, &a, &b, a.duration_ms);
        b.vocal_start_ms = 6_000;
        assert!(reply(&b).is_none(), "do not skip the opening line");
    }

    #[test]
    fn let_a_slower_groove_answer_the_last_measured_fill() {
        use crate::types::{Beat, Reverb, Window};
        let n = Edge::LEVELS;
        let hit = |at_ms| Beat { at_ms, downbeat: true, sure: true };
        let mut tail = Edge { levels: vec![20; n], parts: vec![150; 4 * n], ..Edge::default() };
        tail.parts[..n].fill(22);
        let mut a = TrackAnalysis {
            exit_ms: 236_000, outro_beats: vec![hit(234_400), hit(236_012)], tail: Some(tail), ..track(150.0)
        };
        let mut head = Edge { levels: vec![52; n], parts: vec![150; 4 * n], ..Edge::default() };
        head.parts[20] = 18;
        let mut b = TrackAnalysis {
            intro_beats: vec![hit(4_080)], vocal_start_ms: 19_000, vocal_end_ms: 180_000, head: Some(head), ..track(116.0)
        };
        let mut m = blank(TransitionKind::ReverbWash, 232_800, 4_060, 7_100, String::new());
        m.in_delay_ms = 1_580;
        m.in_fade_end_ms = 1_600;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 400, end_ms: 1_600 }, decay_s: 2.4, wet_db: -2.0, low_cut_hz: 350.0,
            freeze_ms: 2_070, fill_break: false, phrase_db: None, landing_db: None,
        });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, b, &dj()), b);
        let fill = play(&a, &b).unwrap();
        assert_eq!(hits_at(&fill, 4_080), 236_012);
        assert_eq!(fill.in_start_ms, b.silence_start_ms);
        assert_eq!(fill.reverb.unwrap().freeze_ms, 0);
        check_skip(&fill, &a, &b, a.duration_ms);
        // Four real bars of the new kit can arrive on the final
        // downbeat. The old song slows down during the pickup.
        let mut drums = TrackAnalysis { intro_bpm: 125.0, bpm: 125.0, ..b.clone() };
        drums.head.as_mut().unwrap().parts[20..60].fill(22);
        drums.intro_beats.push(hit(11_760));
        let ride = play(&a, &drums).unwrap();
        let at = swap_at(&ride) as f64;
        assert!(ride.in_delay_ms > 0 && ride.out_glide.is_some());
        assert!((ride.out_start_ms as f64 + ride.out_heard_ms(at) - 236_012.0).abs() <= 1.0);
        assert!((ride.in_start_ms as f64 + ride.in_song_ms(at) - 11_760.0).abs() <= 1.0);
        assert!(ride.tempo_ramp_ms > 0 && ride.held_back.unwrap().at_ms > ride.in_delay_ms);
        check_skip(&ride, &a, &drums, a.duration_ms);
        for settings in [
            AutoMixSettings { keep_pitch: false, ..dj() },
            AutoMixSettings { bass_swap: false, ..dj() },
            AutoMixSettings { max_tempo_change_pct: 4.0, ..dj() },
        ] {
            let plain = moves::answer_ending(&m, &unmatched(&a, &drums, &settings), &drums).unwrap();
            assert!(plain.out_glide.is_none());
            assert_eq!(hits_at(&plain, 4_080), 236_012);
        }
        drums.intro_grid_to_ms = 9_000;
        assert!(play(&a, &drums).unwrap().out_glide.is_none(), "the recording drifts before the fourth bar");
        drums.intro_grid_to_ms = 0;
        drums.intro_beats[1].sure = false;
        assert!(play(&a, &drums).unwrap().out_glide.is_none());

        a.outro_beats[1].sure = false;
        assert!(play(&a, &b).is_none());
        a.outro_beats[1].sure = true;
        b.head.as_mut().unwrap().parts[..20].fill(16);
        assert!(play(&a, &b).is_none(), "two tempos in the pickup");
    }

    #[test]
    fn only_a_running_drum_fill_carries_the_first_spoken_word() {
        use crate::types::{Beat, Reverb};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[..2 * n].fill(28);
        let mut a = TrackAnalysis { stop_ms: 237_600, vocal_end_ms: 231_000, tail: Some(tail), ..track(150.0) };
        let mut head = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[3 * n + 9..].fill(24);
        let b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 1_800, vocal_end_ms: 140_000,
            intro_beats: vec![Beat { at_ms: 110, sure: true, downbeat: true }], ..track(100.0)
        };
        let mut m = blank(TransitionKind::ReverbWash, 234_000, 100, 7_000, String::new());
        m.out_fade_start_ms = 1_400;
        m.out_fade_end_ms = 1_700;
        m.in_fade_end_ms = 1_200;
        m.bass_swap = Some(BassSwap { at_ms: 1_500, len_ms: 100, cut_hz: BASS_CUT_HZ });
        m.reverb = Some(Reverb {
            send: crate::types::Window { start_ms: 0, end_ms: 1_700 }, decay_s: 9.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let play = |a: &TrackAnalysis| moves::answer_ending(&m, &unmatched(a, &b, &dj()), &b);
        let fill = play(&a).unwrap();
        assert_eq!(hits_at(&fill, b.vocal_start_ms), fill.out_start_ms + fill.in_fade_end_ms);
        assert!(fill.out_fade_end_ms > fill.in_fade_end_ms + 600);
        assert!(fill.reverb.unwrap().decay_s < 3.0 && fill.fader_ride.unwrap().db < 0.0);
        check_skip(&fill, &a, &b, a.duration_ms);
        let mut later = m.clone();
        later.out_fade_end_ms += 1_000;
        let riff = TrackAnalysis { vocal_start_ms: 2_800, ..b.clone() };
        assert!(moves::answer_ending(&later, &unmatched(&a, &riff, &dj()), &riff).is_none(), "a riff longer than a bar");
        a.tail.as_mut().unwrap().parts[n..2 * n].fill(180);
        assert!(play(&a).is_none(), "a lone crash has no groove beneath it");
    }

    #[test]
    fn a_spoken_pickup_already_cued_mid_line_can_wait_for_the_drop() {
        use crate::types::{Beat, VocalSpan};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![28; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[3 * n + 254..3 * n + 263].fill(28);
        let line = VocalSpan { start_ms: 220_000, end_ms: 234_000 };
        let a = TrackAnalysis { exit_ms: 224_000, vocal_end_ms: line.end_ms, vocals: vec![line], tail: Some(tail), ..track(86.0) };
        let mut head = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[3 * n..3 * n + 38].fill(26);
        head.parts[3 * n + 44..].fill(22);
        let mut b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 220, vocal_end_ms: 120_000, drop_ms: 8_000,
            vocals: vec![VocalSpan { start_ms: 220, end_ms: 21_000 }],
            intro_beats: vec![Beat { at_ms: 8_000, sure: true, downbeat: true }], ..track(120.0)
        };
        let mut m = blank(TransitionKind::ReverbWash, 228_000, 4_000, 12_000, String::new());
        m.out_fade_start_ms = 4_000;
        let play = |b: &TrackAnalysis| moves::answer_ending(&m, &unmatched(&a, b, &dj()), b);
        let answer = play(&b).unwrap();
        assert_eq!(hits_at(&answer, b.drop_ms), a.vocal_end_ms - 250);
        assert_eq!(answer.in_start_ms + answer.in_fade_end_ms - answer.in_delay_ms, b.drop_ms);
        check_skip(&answer, &a, &b, a.duration_ms);
        b.head.as_mut().unwrap().parts[3 * n + 40] = 18;
        assert!(play(&b).is_none(), "a sung drop would skip straight into a word");
    }

    #[test]
    fn the_last_bar_can_carry_an_opening_chant_if_the_beats_hold() {
        use crate::types::{Beat, HeldBack, Part};
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[..n].fill(22);
        let a = TrackAnalysis {
            vocal_end_ms: 233_200, tail: Some(tail),
            outro_beats: (0..20).map(|i| Beat { at_ms: 226_000 + i * 500, downbeat: i % 4 == 0, sure: true }).collect(),
            ..track(120.0)
        };
        let mut head = Edge { parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[..n].fill(22);
        head.parts[3 * n + 5..].fill(20);
        let mut b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 1_010, vocal_end_ms: 170_000,
            intro_beats: (0..20).map(|i| Beat { at_ms: 140 + i * 490, downbeat: i % 4 == 0, sure: true }).collect(),
            ..track(60_000.0 / 490.0)
        };
        let mut mix = blank(TransitionKind::BeatMatched, 223_000, 140, 16_000, String::new());
        mix.held_back = Some(HeldBack { part: Part::Voice, from_ms: 200, at_ms: 6_000, db: -60.0 });
        mix.tempo_ratio = 0.98;
        let play = |b: &TrackAnalysis| moves::trade_bar(&mix, &unmatched(&a, b, &dj()), b);
        let p = play(&b).unwrap();
        assert!(p.held_back.is_none() && p.out_unsung_from_ms.is_none());
        for (i, beat) in b.intro_beats[..4].iter().enumerate() {
            let at = p.out_start_ms + p.wall_of_in_song(beat.at_ms as f64).round() as i64;
            assert_eq!(at, 234_000 + i as i64 * 500);
        }
        check_skip(&p, &a, &b, a.duration_ms);
        b.intro_beats[1].at_ms += 45;
        assert!(play(&b).is_none(), "a late clap would double the beat");
    }

    #[test]
    fn the_first_kick_answers_the_last_accent_before_a_quiet_coda() {
        use crate::types::{Beat, VocalSpan};
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[..260].fill(22);
        tail.levels[260..].fill(40);
        let mut a = TrackAnalysis {
            exit_ms: 232_000, stop_ms: 238_200, vocal_end_ms: 235_000, tail: Some(tail),
            outro_beats: vec![Beat { at_ms: 232_500, sure: true, downbeat: false }], ..track(120.0)
        };
        let mut head = Edge { levels: vec![30; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[31..n].fill(24);
        let mut b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 14_000, vocal_end_ms: 180_000, drop_ms: 6_100,
            intro_beats: vec![Beat { at_ms: 6_100, sure: true, downbeat: true }], ..track(96.0)
        };
        let mut wash = blank(TransitionKind::ReverbWash, 229_000, 100, 9_000, String::new());
        wash.in_fade_end_ms = 4_500;
        wash.out_fade_start_ms = 6_000;
        wash.high_pass = Some(Sweep { start_ms: 6_000, end_ms: 9_000, from_hz: 20.0, to_hz: 300.0 });
        wash.bass_swap = Some(BassSwap { at_ms: 5_875, len_ms: 125, cut_hz: 180.0 });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, b, &dj()), b);
        let joined = play(&a, &b).unwrap();
        assert_eq!(hits_at(&joined, b.drop_ms), 232_500);
        assert_eq!(joined.in_start_ms, wash.in_start_ms);
        assert_eq!(joined.bass_swap, wash.bass_swap);
        check_skip(&joined, &a, &b, a.duration_ms);
        assert!(joined.fader_ride.is_none());
        a.tail.as_mut().unwrap().parts[3 * n + 250..3 * n + 260].fill(22);
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(24);
        let ride = play(&a, &b).unwrap().fader_ride.unwrap();
        assert!(ride.db < 0.0 && !ride.outgoing);
        assert_eq!(ride.window.end_ms, wash.out_fade_start_ms);
        a.vocals.push(VocalSpan { start_ms: 231_000, end_ms: 235_000 });
        assert!(play(&a, &b).is_none());
        a.vocals.clear();
        a.tail.as_mut().unwrap().parts[3 * n + 275] = 18;
        assert!(play(&a, &b).is_none(), "a voice returns after the break");
        a.tail.as_mut().unwrap().parts[3 * n + 275] = 180;
        b.head.as_mut().unwrap().parts[..24].fill(18);
        assert!(play(&a, &b).is_none(), "the two drummers would overlap");
    }

    #[test]
    fn a_drum_reply_needs_every_shared_attack_and_no_competing_band() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![18; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[275..].fill(70);
        tail.parts[..n].fill(26);
        let a = TrackAnalysis {
            exit_ms: 230_000, tail: Some(tail),
            outro_beats: (0..=6).map(|i| Beat { at_ms: 227_000 + i * 500, sure: true, downbeat: i % 4 == 0 }).collect(),
            ..track(120.0)
        };
        let mut head = Edge { levels: vec![24; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[..n].fill(24);
        let mut b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 10_000, vocal_end_ms: 170_000,
            intro_beats: (0..=4).map(|i| Beat { at_ms: 300 + i * 750, sure: true, downbeat: i % 4 == 0 }).collect(),
            ..track(80.0)
        };
        let mut wash = blank(TransitionKind::ReverbWash, a.exit_ms, 280, 6_000, String::new());
        wash.in_delay_ms = 1_230;
        wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
        let play = |b: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(&a, b, &dj()), b);
        let reply = play(&b).unwrap();
        for i in 0..=2 {
            assert_eq!(hits_at(&reply, b.intro_beats[2 * i].at_ms), a.outro_beats[3 * i].at_ms);
        }
        check_skip(&reply, &a, &b, a.duration_ms);
        b.intro_beats[2].sure = false;
        assert!(play(&b).is_none());
        b.intro_beats[2].sure = true;
        b.head.as_mut().unwrap().parts[2 * n..3 * n].fill(22);
        assert!(play(&b).is_none());
    }

    #[test]
    fn the_first_answer_follows_the_shout_before_its_drum_tail_fades() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[285..].fill(65);
        tail.parts[3 * n + 275] = 18;
        let mut a = TrackAnalysis {
            vocal_end_ms: 235_300, tail: Some(tail),
            outro_beats: vec![Beat { at_ms: 235_000, sure: true, downbeat: true }], ..track(120.0)
        };
        let mut head = Edge { levels: vec![22; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[3 * n + 5..3 * n + 8].fill(20);
        let b = TrackAnalysis {
            head: Some(head), vocal_start_ms: 7_000, vocal_end_ms: 190_000,
            intro_beats: vec![Beat { at_ms: 400, sure: true, downbeat: true }], ..track(100.0)
        };
        let mut wash = blank(TransitionKind::ReverbWash, 234_000, 380, 6_000, String::new());
        wash.in_delay_ms = 1_980;
        wash.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 6_000, from_hz: 20.0, to_hz: 300.0 });
        let play = |a: &TrackAnalysis| moves::answer_ending(&wash, &unmatched(a, &b, &dj()), &b);
        let reply = play(&a).unwrap();
        assert_eq!(hits_at(&reply, 400), 235_500);
        check_skip(&reply, &a, &b, a.duration_ms);
        a.tail.as_mut().unwrap().parts[3 * n + 280] = 18;
        assert!(play(&a).is_none(), "the singer comes back");
    }

    #[test]
    fn the_pickup_over_a_fading_chorus_keeps_its_kick_on_the_downbeat() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[n - 25..].fill(64);
        tail.parts[..n].fill(28);
        tail.parts[2 * n..3 * n].fill(24);
        let mut a = TrackAnalysis {
            exit_ms: 230_100, vocal_end_ms: 234_000, tail: Some(tail),
            outro_beats: vec![Beat { at_ms: 230_120, downbeat: true, sure: true }],
            ..track(120.0)
        };
        let mut head = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[50..n].fill(26);
        head.parts[2 * n..3 * n].fill(24);
        head.parts[3 * n + 43..].fill(24);
        let mut b = TrackAnalysis {
            vocal_start_ms: 8_620, vocal_end_ms: 200_000, head: Some(head),
            intro_beats: vec![Beat { at_ms: 10_120, downbeat: true, sure: true }],
            intro_bars: vec![BarProfile { start_ms: 10_120, ..band(0) }], ..track(120.0)
        };
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| {
            moves::over_fade(&unmatched(a, b, s), b, &ear::Ear::of(a, b).unwrap())
        };
        let s = dj();
        let p = mix(&a, &b, &s).unwrap();
        let swap = p.bass_swap.unwrap();
        assert_eq!(hits_at(&p, 10_120), 230_120);
        assert_eq!(p.out_start_ms + swap.at_ms + swap.len_ms, 230_120);
        assert!(p.in_start_ms + p.in_fade_end_ms < b.vocal_start_ms);
        assert!(p.out_unsung_from_ms.is_none() && p.held_back.is_none());
        check_skip(&p, &a, &b, a.duration_ms);
        assert!(mix(&a, &b, &AutoMixSettings { bass_swap: false, ..s.clone() }).is_none());
        b.intro_beats[0].sure = false;
        assert!(mix(&a, &b, &s).is_none());
        b.intro_beats[0].sure = true;
        a.tail.as_mut().unwrap().parts[4 * n - 50] = 24;
        assert!(mix(&a, &b, &s).is_none(), "don't cover a returning lead");
    }

    #[test]
    fn a_kick_and_vocal_enter_together_after_the_last_shout() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![180; 4 * n], ..Edge::default() };
        tail.parts[3 * n + 245..3 * n + 250].fill(24);
        let mut a = TrackAnalysis {
            exit_ms: 230_000, tail: Some(tail),
            outro_beats: vec![
                Beat { at_ms: 230_000, sure: true, downbeat: true },
                Beat { at_ms: 232_000, sure: true, downbeat: true },
                Beat { at_ms: 232_500, sure: true, downbeat: false },
            ], ..track(120.0)
        };
        let mut b = TrackAnalysis {
            vocal_start_ms: 100, vocal_end_ms: 210_000,
            intro_beats: vec![Beat { at_ms: 300, sure: true, downbeat: true }],
            intro_bars: vec![BarProfile { start_ms: 300, low_db: -1.0, pulse: 1.0, voice: 0.9, ..Default::default() }],
            head: Some(Edge { parts: vec![24; 4 * n], ..Edge::default() }), ..track(122.0)
        };
        let s = dj();
        let mut m = blank(TransitionKind::BeatMatched, 224_000, 200, 12_000, String::new());
        m.tempo_ratio = 120.0 / 122.0;
        m.in_fade_start_ms = 2_000;
        let answer = |a: &TrackAnalysis, b: &TrackAnalysis, m: &TransitionPlan| moves::answer_on_kick(m, &unmatched(a, b, &s), b);
        let playing = answer(&a, &b, &m).unwrap();
        assert_eq!(playing.in_start_ms, 0);
        assert!(hits_at(&playing, 300).abs_diff(232_000) < 10);
        assert_eq!(playing.tempo_ratio, m.tempo_ratio);
        assert!(playing.in_fade_end_ms <= playing.in_delay_ms + 300);
        check_skip(&playing, &a, &b, a.duration_ms);
        a.outro_beats.truncate(1);
        let ringing = answer(&a, &b, &m).unwrap();
        assert_eq!(hits_at(&ringing, 300), 231_000);
        assert_eq!(ringing.tempo_ratio, 1.0);
        m.in_fade_start_ms = 0;
        assert!(answer(&a, &b, &m).is_none());
        m.in_fade_start_ms = 2_000;
        b.intro_bars[0].pulse = 0.0;
        assert!(answer(&a, &b, &m).is_none());
        b.intro_bars[0].pulse = 1.0;
        a.tail.as_mut().unwrap().parts[3 * n + 255] = 24;
        assert!(answer(&a, &b, &m).is_none(), "the singer comes back");
    }

    #[test]
    fn the_opening_riff_answers_a_chord_only_when_the_next_line_is_buried() {
        use crate::types::Beat;
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![20; n], parts: vec![180; 4 * n], ..Edge::default() };
        tail.levels[275..].fill(72);
        tail.parts[..261].fill(24);
        tail.parts[2 * n..2 * n + 275].fill(20);
        let mut a = TrackAnalysis {
            exit_ms: 232_000, outro_beats: vec![Beat { at_ms: 232_000, sure: true, downbeat: true }],
            tail: Some(tail), ..track(120.0)
        };
        let mut head = Edge { levels: vec![24; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[2 * n..2 * n + 8].fill(30);
        head.parts[3 * n + 8..3 * n + 16].fill(34);
        let b = TrackAnalysis {
            vocal_start_ms: 1_600, vocal_end_ms: 120_000, head: Some(head),
            intro_beats: vec![Beat { at_ms: 200, sure: true, downbeat: true }], ..track(120.0)
        };
        let s = dj();
        let mut m = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms) = (400, 12_000);
        let answer = |a: &TrackAnalysis, m: &TransitionPlan| moves::answer_chord(m, &unmatched(a, &b, &s), &b);
        let p = answer(&a, &m).unwrap();
        assert_eq!(hits_at(&p, 200), 232_500);
        assert!(p.out_start_ms + p.out_heard_until_ms() as i64 <= hits_at(&p, b.vocal_start_ms));
        check_skip(&p, &a, &b, a.duration_ms);
        m.out_gain_db = -12.0;
        assert!(answer(&a, &m).is_none(), "the faders already protect the voice");
        m.out_gain_db = 0.0;
        a.tail.as_mut().unwrap().parts[3 * n + 260..3 * n + 263].fill(24);
        assert_eq!(hits_at(&answer(&a, &m).unwrap(), 200), 233_000, "wait another beat for the chant");
        a.tail.as_mut().unwrap().parts[265] = 24;
        assert!(answer(&a, &m).is_none(), "the drummer returns");
    }

    #[test]
    fn a_riff_answers_a_recorded_fade_on_its_first_stroke() {
        use crate::types::Beat;
        let mut a = profiled(track(100.0), |i| BarProfile {
            level_db: -4.0 * i.saturating_sub(27) as f32, ..band(i)
        });
        let mut levels = vec![18; Edge::LEVELS];
        for (i, db) in levels[Edge::LEVELS - 60..].iter_mut().enumerate() {
            *db += i as u8;
        }
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[..Edge::LEVELS - 32].fill(28);
        parts[2 * Edge::LEVELS..3 * Edge::LEVELS].copy_from_slice(&levels);
        a.tail = Some(Edge { levels, parts, ..Edge::default() });
        a.exit_ms = 228_120;
        a.outro_beats = (0..16).map(|i| Beat { at_ms: 228_120 + i * 600, downbeat: i % 4 == 0, sure: true }).collect();
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[36..Edge::LEVELS].fill(28);
        let mut levels = vec![18; Edge::LEVELS];
        levels[..36].fill(28);
        parts[2 * Edge::LEVELS..3 * Edge::LEVELS].copy_from_slice(&levels);
        let b = profiled(loose(TrackAnalysis {
            head: Some(Edge { parts, levels, ..Edge::default() }),
            intro_beats: vec![Beat { at_ms: 120, downbeat: true, sure: true }],
            intro_end_ms: 8_120, drop_ms: 8_120, ..track(120.0)
        }), |i| if i < 4 { BarProfile { level_db: -5.0, ..held_back(i) } } else { band(i) });
        let mix = |a: &TrackAnalysis| plan(Some(a), Some(&b), 240_000, 240_000, &dj_apart());
        let p = mix(&a);
        let stroke = hits_at(&p, 120);
        assert_eq!(stroke, a.exit_ms, "{p:?}");
        assert!(p.in_start_ms < 120 && p.out_start_ms + p.in_fade_end_ms <= stroke);
        assert!(p.out_start_ms + p.out_fade_start_ms >= stroke + 2_400);
        assert!(p.out_start_ms + p.out_fade_end_ms <= stroke + 6_000 && p.reverb.is_none());
        assert_eq!(p.tempo_ratio, 1.0);
        check_skip(&p, &a, &b, a.duration_ms);
        let short = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 4.0, ..dj_apart() });
        assert!(short.duration_ms <= 4_000);
        a.outro_bars.last_mut().unwrap().level_db = 0.0;
        assert_ne!(hits_at(&mix(&a), 120), stroke, "the band comes back");
    }

    #[test]
    fn a_bare_cue_opens_before_the_attack_without_moving_it() {
        let a = profiled(track(95.0), band);
        let head = Some(Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() });
        let drop = 8_120;
        let b = profiled(TrackAnalysis { head, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, |i| if i < 4 { held_back(i) } else { band(i) });
        let s = AutoMixSettings { bass_swap: false, ..dj() };
        let p = moves::segues(&unmatched(&a, &b, &s)).into_iter().map(|m| m.plan).find(|p| (p.in_start_ms - drop).abs() < 60).unwrap();
        assert!(p.in_fade_start_ms < p.in_fade_end_ms && p.bass_swap.is_none(), "{p:?}");
        assert_eq!(hits_at(&p, drop), p.out_start_ms + p.in_fade_end_ms);
        assert!(on_downbeat(&a, hits_at(&p, drop) as f64));
    }

    #[test]
    fn a_guitar_pickup_fills_the_dip_without_moving_either_downbeat() {
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![18; n], parts: vec![160; 4 * n], ..Edge::default() };
        tail.parts[2 * n..3 * n].fill(18);
        tail.levels[n - 55..].fill(32);
        tail.parts[3 * n - 55..3 * n].fill(32);
        let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.0) }, band);
        let mut head = Edge { levels: vec![18; n], parts: vec![160; 4 * n], ..Edge::default() };
        head.levels[100..].fill(26);
        head.parts[2 * n..2 * n + 100].fill(18);
        head.parts[2 * n + 100..3 * n].fill(30);
        head.parts[100..n].fill(28);
        let hit = 20_120;
        let mut b = profiled(TrackAnalysis { head: Some(head), intro_end_ms: hit, drop_ms: hit, ..track(120.0) },
            |i| if i < 10 { held_back(i) } else { band(i) });
        let mix = |b: &TrackAnalysis| {
            let ear = ear::Ear::of(&a, b).unwrap();
            clean_switch(&unmatched(&a, b, &dj()), Some(&ear), |x| {
                let p = x.plan;
                let lands = hits_at(p, hit);
                lands == 230_120 && lands == p.out_start_ms + p.out_fade_start_ms && p.in_start_ms >= hit - 2_000
            }).unwrap().plan
        };
        let opening = mix(&b);
        assert!(opening.in_fade_end_ms - opening.in_delay_ms >= 1_000, "{opening:?}");
        assert_eq!(hits_at(&opening, hit), 230_120);
        // The stems alone can suggest an audible pickup when the
        // measured stereo recording has very little left.
        b.head.as_mut().unwrap().levels[..100].fill(70);
        assert_eq!(mix(&b).in_start_ms, hit - DECLICK_MS as i64, "a quiet pickup cannot carry the fade");
    }

    #[test]
    fn a_solo_pickup_belongs_with_the_first_drum_hit() {
        let a = profiled(track(95.0), band);
        let (word, hit) = (7_000, 8_120);
        let n = Edge::LEVELS;
        let mut head = Edge { levels: vec![26; n], bass_percent: vec![10; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[3 * n + 35..].fill(28);
        head.parts[41..n].fill(26);
        let mut b = profiled(TrackAnalysis {
            head: Some(head), vocal_start_ms: word, vocal_end_ms: 180_000, drop_ms: hit, intro_end_ms: hit, ..track(120.)
        }, |i| if i < 4 { held_back(i) } else { band(i) });
        let offers = |b: &TrackAnalysis| {
            let moves = moves::segues(&unmatched(&a, b, &dj()));
            let from = |t: i64| moves.iter().any(|m| (m.plan.in_start_ms - t).abs() <= 60);
            (from(word - Edge::LEVEL_MS), from(hit))
        };
        assert_eq!(offers(&b), (true, false), "don't drop the singer's pickup to enter on the kick");
        b.head.as_mut().unwrap().bass_percent[35] = 80;
        assert_eq!(offers(&b), (false, true), "a bass groove can already support the entrance");
        let head = b.head.as_mut().unwrap();
        head.bass_percent[35] = 10;
        head.parts[..41].fill(26);
        assert_eq!(offers(&b), (false, true), "don't lay a different beat across the old one");
    }

    #[test]
    fn a_hit_in_the_middle_of_a_line_loses_to_the_same_hit_after_a_rest() {
        let a = profiled(track(95.), band);
        let n = Edge::LEVELS;
        let drop = 8_120;
        let head = Edge { levels: vec![22; n], parts: vec![32; 4 * n], ..Edge::default() };
        let mut b = profiled(TrackAnalysis {
            head: Some(head), vocal_start_ms: 3_000, vocal_end_ms: 165_000, drop_ms: drop, intro_end_ms: drop, ..track(120.)
        }, |i| if i < 4 { held_back(i) } else { band(i) });
        let hit = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &dj())).into_iter()
            .filter(|m| (m.plan.in_start_ms - drop).abs() <= 60).map(|m| m.worth)
            .max_by(f64::total_cmp).expect("keep the hit available");
        let mid_line = hit(&b);
        b.head.as_mut().unwrap().parts[3 * n + 34..3 * n + 40].fill(180);
        assert!(hit(&b) > mid_line);
    }

    #[test]
    fn a_quiet_voice_after_a_rest_can_answer_the_last_beat_without_a_drop() {
        let a = profiled(track(95.0), band);
        let n = Edge::LEVELS;
        let mut head = Edge { levels: vec![28; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.levels[45..50].fill(86);
        head.levels[50..55].fill(52);
        head.parts[3 * n + 50..3 * n + 55].fill(52);
        let mut b = profiled(TrackAnalysis {
            head: Some(head), vocal_start_ms: 10_000, vocal_end_ms: 180_000, ..track(120.)
        }, held_back);
        let pickup = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &dj())).into_iter()
            .find(|m| (m.plan.in_start_ms - 9_800).abs() <= 60).map(|m| m.plan);
        let p = pickup(&b).expect("a breath before an exposed first line");
        assert!(p.out_start_ms + p.in_fade_end_ms <= hits_at(&p, b.vocal_start_ms));
        b.head.as_mut().unwrap().levels[45..50].fill(28);
        assert!(pickup(&b).is_none(), "keep the accompaniment running into the word");
        let head = b.head.as_mut().unwrap();
        head.levels[45..50].fill(86);
        head.parts[2 * n + 50..2 * n + 55].fill(44);
        assert!(pickup(&b).is_none(), "a voice behind the band is not the attack");
    }

    #[test]
    fn an_unaccompanied_first_word_answers_the_stop_between_beats() {
        let a = profiled(TrackAnalysis { stop_ms: 237_400, ..track(120.0) }, band);
        let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        head.parts[3 * Edge::LEVELS..].fill(28);
        let mut b = profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 100, vocal_end_ms: 180_000, ..track(90.0) }, band);
        let s = dj();
        let answers = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s));
        let choices = answers(&b);
        assert_eq!(choices.len(), 1);
        let p = &choices[0].plan;
        assert_eq!(hits_at(p, b.vocal_start_ms), a.stop_ms);
        assert_eq!(p.out_start_ms + p.in_fade_end_ms, a.stop_ms);
        assert!(p.in_fade_start_ms < p.in_fade_end_ms && p.reverb.is_some());
        // The quiet bar after the drum fill was measured 2 ms early.
        let mut fill = a.clone();
        let last = fill.outro_bars.last_mut().unwrap();
        last.start_ms = fill.stop_ms - 2;
        last.level_db = -22.0;
        assert_eq!(hits_at(&switched(&fill, &b), b.vocal_start_ms), fill.stop_ms);
        b.head.as_mut().unwrap().parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
        assert!(!moves::starts_solo(&b), "a loud band already carries the entrance");
        assert!(answers(&b).len() > 1, "allow the other beats again");
    }

    fn quiet_first_line() -> TrackAnalysis {
        let mut head = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        head.levels[..9].fill(58);
        head.parts[3 * Edge::LEVELS..3 * Edge::LEVELS + 9].fill(58);
        profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 100, vocal_end_ms: 150_000, ..track(95.) }, band)
    }

    #[test]
    fn a_quiet_first_line_gets_the_room_and_gives_it_back_to_the_band() {
        let a = profiled(TrackAnalysis { stop_ms: 237_400, ..track(120.) }, band);
        let mut b = quiet_first_line();
        assert!(!moves::starts_solo(&b));
        b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
        assert!(moves::starts_solo(&b));
        let p = switched(&a, &b);
        let Some(crate::types::Opening::Lead { window, .. }) = p.opening else { panic!("{p:?}") };
        assert_eq!(hits_at(&p, 100), a.stop_ms);
        assert_eq!(p.out_start_ms + window.end_ms, hits_at(&p, 1_800));
        assert!(p.out_fade_end_ms <= window.start_ms + 200, "clear the old drums");
        let gains = super::super::mixer::deck_gains(&p);
        assert!(gains(window.start_ms as f64 + 500.).1 > 2.0);
        assert_eq!(gains(window.end_ms as f64).1, 1.0, "no boost on the attack");
    }

    #[test]
    fn a_solo_answer_waits_for_the_last_chord_of_a_quiet_riff() {
        let mut tail = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
        tail.levels[251..].fill(46);
        tail.parts[2 * Edge::LEVELS + 251..3 * Edge::LEVELS].fill(50);
        let mut a = profiled(TrackAnalysis { tail: Some(tail), exit_ms: 230_120, ..track(120.) },
            |i| BarProfile { pulse: 0.25, ..band(i) });
        for bar in a.outro_bars.iter_mut().filter(|bar| bar.start_ms >= 230_120) { bar.level_db = -13.0; }
        let mut b = quiet_first_line();
        let head = b.head.as_mut().unwrap();
        head.levels[..9].fill(34);
        head.parts[3 * Edge::LEVELS..3 * Edge::LEVELS + 9].fill(34);
        assert!(moves::starts_solo(&b));
        let answer = switched(&a, &b);
        assert_eq!(hits_at(&answer, b.vocal_start_ms), a.exit_ms);
        assert!(answer.out_start_ms + answer.out_fade_end_ms > a.exit_ms);
    }

    #[test]
    fn the_band_can_take_over_after_a_short_first_line_over_the_old_bass() {
        let tail = Edge { levels: vec![18; Edge::LEVELS], bass_percent: vec![85; Edge::LEVELS], ..Edge::default() };
        let mut a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
        let mut b = quiet_first_line();
        b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
        let pickup = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &dj())).into_iter().map(|m| m.plan)
            .find(|p| p.in_start_ms == 100 && p.opening.is_some() && p.in_delay_ms < 500);
        let p = pickup(&a).expect("sing the first words over the bass");
        let swap = p.bass_swap.unwrap();
        assert_eq!(hits_at(&p, 1_800), p.out_start_ms + swap.at_ms + swap.len_ms);
        for low in [30, u8::MAX] {
            a.tail.as_mut().unwrap().bass_percent.fill(low);
            assert!(pickup(&a).is_none());
        }
        a.tail.as_mut().unwrap().bass_percent.fill(85);
        a.vocal_end_ms = a.duration_ms;
        assert!(pickup(&a).is_none(), "never over another singer");
    }

    #[test]
    fn clearing_the_last_drum_for_a_quiet_word_leaves_a_short_tail() {
        let mut tail = Edge { levels: vec![20; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        // A final hit at 234.12 s is loud for one beat but leaves the rest of the bar free.
        tail.parts[..Edge::LEVELS - 28].fill(20);
        let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
        let mut b = quiet_first_line();
        b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 1_800 });
        let p = moves::segues(&unmatched(&a, &b, &dj())).into_iter().map(|m| m.plan)
            .find(|m| m.opening.is_some() && hits_at(m, 100) == 234_120).expect("a quiet answer on the last hit");
        let word = hits_at(&p, b.vocal_start_ms) - p.out_start_ms;
        assert!(p.out_fade_end_ms <= word + 125);
        let r = p.reverb.expect("leave the room under the word");
        assert_eq!(r.send.end_ms, word);
        assert!(r.decay_s <= 4.0 && r.wet_db < 0.0);
    }

    #[test]
    fn a_word_before_a_breath_can_open_over_the_last_two_fading_beats() {
        let tail = Edge { levels: vec![40; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        let mut a = profiled(TrackAnalysis { tail: Some(tail), stop_ms: 237_400, lufs: -12.0, ..track(120.) }, band);
        let mut b = quiet_first_line();
        b.silence_start_ms = 0;
        b.lufs = a.lufs;
        b.vocals.push(crate::types::VocalSpan { start_ms: 100, end_ms: 2_400 });
        let levels = &mut b.head.as_mut().unwrap().levels;
        levels[..5].copy_from_slice(&[39, 95, 144, 142, 57]);
        levels[5..35].fill(44);
        let p = switched(&a, &b);
        let Some(crate::types::Opening::Lead { window, from_db, .. }) = p.opening else { panic!("{p:?}") };
        assert_eq!(hits_at(&p, 0), a.stop_ms - 1_000);
        assert_eq!(p.in_delay_ms, window.start_ms);
        assert!(p.in_fade_end_ms <= window.start_ms + 20 && from_db <= 6.0);
        let gains = super::super::mixer::deck_gains(&p);
        assert!(gains(window.start_ms as f64 + 1_000.).1 > 1.5);
        assert_eq!(gains(window.end_ms as f64 + 100.).1, 1.0);
        a.tail.as_mut().unwrap().levels.fill(20);
        assert_eq!(hits_at(&switched(&a, &b), 0), a.stop_ms, "keep clear of a loud finish");
    }

    #[test]
    fn the_new_hit_arrives_before_a_sustained_chord_dies_away() {
        let mut tail = Edge { levels: vec![18; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], bass_percent: vec![4; Edge::LEVELS], ..Edge::default() };
        tail.parts[2 * Edge::LEVELS..3 * Edge::LEVELS].fill(24);
        tail.levels[281..].fill(180);
        let mut a = profiled(TrackAnalysis { tail: Some(tail), exit_ms: 236_120, ..track(120.0) }, band);
        let b = profiled(track(95.0), band);
        let s = dj();
        let chord = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &s)).into_iter().map(|m| m.plan)
            .find(|p| p.reverb.is_some() && p.fader_ride.is_some_and(|r| r.db < 0.0));
        let p = chord(&a).expect("a full bar of sustained music");
        assert_eq!(hits_at(&p, b.beat_offset_ms as i64), a.exit_ms - 500);
        assert!(p.out_start_ms + p.out_fade_end_ms > a.exit_ms);
        a.tail.as_mut().unwrap().bass_percent[278] = 50;
        assert!(chord(&a).is_none(), "a bass pulse rules out holding the chord over the hit");
    }

    #[test]
    fn a_new_beat_can_replace_the_backing_under_an_unaccompanied_last_bar() {
        let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.parts[3 * Edge::LEVELS + 210..3 * Edge::LEVELS + 238].fill(26);
        let mut a = sung_bars(TrackAnalysis {
            vocal_start_ms: 20_000, vocal_end_ms: 227_600, outro_start_ms: 230_120, tail: Some(tail), ..track(120.0)
        });
        let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        head.parts[..Edge::LEVELS].fill(24);
        head.parts[3 * Edge::LEVELS + 15..].fill(24);
        let mut b = profiled(TrackAnalysis { vocal_start_ms: 3_000, vocal_end_ms: 90_000, head: Some(head), ..track(120.0) }, band);
        let s = dj();
        let lay = |a: &TrackAnalysis, b: &TrackAnalysis| moves::last_bar(&unmatched(a, b, &s), b);
        let m = lay(&a, &b).expect("a full bar of clean drums");
        assert_eq!((m.out_start_ms, m.out_fade_end_ms), (226_120, 2_000));
        assert!(m.out_start_ms + m.out_fade_start_ms >= a.vocal_end_ms);
        assert!(hits_at(&m, b.vocal_start_ms) > m.out_start_ms + m.out_fade_end_ms);
        b.vocals.push(crate::types::VocalSpan { start_ms: 1_000, end_ms: 2_000 });
        assert!(lay(&a, &b).is_none(), "a timed pickup takes priority");
        b.vocals.clear();
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(26);
        assert!(lay(&a, &b).is_none(), "the old drummer is still playing");
    }

    #[test]
    fn a_measured_syllable_can_outlast_the_lyrics_and_a_hook_can_precede_them() {
        use crate::types::Beat;
        let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.parts[3 * Edge::LEVELS + 235..3 * Edge::LEVELS + 272].fill(28);
        let a = sung_bars(TrackAnalysis {
            vocal_start_ms: 20_000, vocal_end_ms: 233_900, exit_ms: 234_120,
            outro_beats: vec![Beat { at_ms: 234_120, downbeat: true, sure: true }],
            tail: Some(tail), ..track(120.0)
        });
        let mut head = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        head.parts[3 * Edge::LEVELS + 20..].fill(26);
        let b = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, head: Some(head), ..track(90.0) }, band);
        let s = dj();
        let p = moves::segues(&unmatched(&a, &b, &s)).into_iter().map(|m| m.plan)
            .find(|m| hits_at(m, 4_100) == 234_620).expect("the next beat after the measured end at 234400");
        assert!(p.out_start_ms + p.out_fade_start_ms >= 234_400);
        assert!(p.in_fade_end_ms + p.out_start_ms < hits_at(&p, 4_100));
        check_skip(&p, &a, &b, 240_000);
    }

    #[test]
    fn a_pickup_can_answer_a_last_line_before_a_late_ad_lib() {
        let mut tail = Edge { levels: vec![18; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.levels[250..].fill(32);
        let voice = &mut tail.parts[3 * Edge::LEVELS..];
        voice[250..270].fill(28);
        voice[288..292].fill(32);
        let mut a = sung_bars(TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 234_000, exit_ms: 231_000, tail: Some(tail), ..track(120.)
        });
        let b = profiled(TrackAnalysis { vocal_start_ms: 1_800, vocal_end_ms: 210_000, ..track(95.) }, band);
        let answers = |a: &TrackAnalysis| moves::segues(&unmatched(a, &b, &dj())).into_iter().map(|m| m.plan)
            .any(|m| m.in_start_ms < b.vocal_start_ms && m.bass_swap.is_some_and(|s| m.out_start_ms + s.at_ms + s.len_ms == a.vocal_end_ms));
        assert!(answers(&a));
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 270..].fill(28);
        assert!(!answers(&a), "no breath for the pickup");
    }

    #[test]
    fn two_exposed_lines_can_meet_across_a_pause_in_the_intro() {
        let mut tail = Edge { parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.parts[3 * Edge::LEVELS + 245..3 * Edge::LEVELS + 270].fill(28);
        let a = sung_bars(TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 234_000, exit_ms: 231_000, tail: Some(tail), ..track(120.0)
        });
        let mut head = Edge { levels: vec![26; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        head.levels[45..50].fill(108);
        head.parts[3 * Edge::LEVELS + 50..].fill(28);
        let mut b = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, head: Some(head), ..track(90.0) }, band);
        let s = dj();
        let answer = |b: &TrackAnalysis| moves::segues(&unmatched(&a, b, &s)).into_iter().map(|m| m.plan)
            .find(|m| hits_at(m, b.vocal_start_ms) == a.vocal_end_ms);
        let m = answer(&b).expect("the last line is finished and the new singer starts alone");
        assert!(m.in_fade_end_ms + m.out_start_ms < a.vocal_end_ms);
        assert!(m.out_fade_start_ms + m.out_start_ms >= a.vocal_end_ms);
        b.head.as_mut().unwrap().levels.fill(26);
        assert!(answer(&b).is_none(), "no cut through a continuing riff");
    }

    #[test]
    fn a_repeated_call_at_the_end_of_the_grid_can_be_answered_but_a_verse_stays() {
        use crate::types::{Beat, VocalSpan};
        let mut mids = vec![40; Edge::LEVELS];
        for i in [210, 230] { mids[i..i + 5].fill(24); }
        let tail = Some(Edge { mids, bass_percent: vec![3; Edge::LEVELS], ..Edge::default() });
        let mut a = TrackAnalysis {
            exit_ms: 222_000, vocal_end_ms: 238_000, tail,
            outro_beats: vec![Beat { at_ms: 222_000, sure: true, downbeat: true }],
            vocals: vec![VocalSpan { start_ms: 221_600, end_ms: 238_000 }], ..track(120.0)
        };
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[3 * Edge::LEVELS + 40..].fill(26);
        let b = TrackAnalysis {
            vocal_start_ms: 8_000, vocal_end_ms: 200_000, head: Some(Edge { parts, ..Edge::default() }), ..track(120.0)
        };
        let s = dj();
        let mut m = blank(TransitionKind::BeatMatched, 214_000, 0, 24_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (4_000, 22_000, 24_000);
        let answer = |a: &TrackAnalysis| moves::spoken_outro(&m, &unmatched(a, &b, &s), &b);
        let p = answer(&a).unwrap();
        assert_eq!(hits_at(&p, b.vocal_start_ms), p.out_start_ms + p.out_fade_start_ms);
        assert!(p.reverb.is_some() && p.out_fade_end_ms < 10_000);
        a.tail.as_mut().unwrap().mids[230..250].fill(55);
        assert!(answer(&a).is_none(), "a long lyric line alone is not a repeat");
    }

    /// The first verse of a song is played, even where its beat starts only after it: a DJ skips a line of it at most.
    /// To know when each word is sung changes nothing about that.
    #[test]
    fn a_dj_plays_the_first_verse_of_a_song_whose_beat_starts_after_it() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..track(128.0) });
        let beat_at = (120.0 + 12.0 * 240_000.0 / 95.0f64).round() as i64;
        let mut b = profiled(TrackAnalysis { drop_ms: beat_at, vocal_start_ms: 2_000, vocal_end_ms: 200_000, ..track(95.0) }, |i| {
            if i < 12 { BarProfile { level_db: -12.0, low_db: -22.0, pulse: 0.2, voice: 1.0, ..band(i) } } else { BarProfile { voice: 1.0, ..band(i) } }
        });
        let level = |i: usize| if i < Edge::LEVELS && (i as i64) * Edge::LEVEL_MS < beat_at { 120 } else { 28 };
        b.head = Some(Edge { parts: (0..4 * Edge::LEVELS).map(level).collect(), ..Edge::default() });
        let starts = |b: &TrackAnalysis| {
            let p = plan(Some(&a), Some(b), 240_000, 240_000, &dj());
            assert!(p.in_start_ms <= 6_000, "{} at {}", p.reason, p.in_start_ms);
            p.in_start_ms
        };
        let unknown = starts(&b);
        b.vocals = (0..40).map(|i| crate::types::VocalSpan { start_ms: 2_000 + 5_000 * i, end_ms: 5_000 + 5_000 * i }).collect();
        assert_eq!(starts(&b), unknown);
    }

    /// A shorter longest mix holds for every move.
    #[test]
    fn a_dj_keeps_to_the_longest_mix_asked_for() {
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
        for seconds in 8..=18 {
            let s = AutoMixSettings { max_transition_s: seconds as f32, ..dj_apart() };
            let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &s);
            assert!(p.duration_ms <= seconds * 1000, "{seconds} s: {p:?}");
        }
    }

    /// An outgoing song dying away, its last bar louder again: a melt works on music still playing, leaving before
    /// the quiet bars, not over them with only that last bar to start from.
    #[test]
    fn a_melt_leaves_before_a_quiet_ending() {
        let tail = |i: usize| match i {
            26..=30 => BarProfile { level_db: -15.0, ..band(i) },
            31 => BarProfile { level_db: -10.0, ..band(i) },
            _ => band(i),
        };
        let a = TrackAnalysis { mixramp_end_ms: 0, ..profiled(track(128.0), tail) };
        let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), held_back);
        // After a glow, or it would glow.
        let s = AutoMixSettings { max_transition_s: 40.0, previous: Some(TransitionKind::ReverbWash), ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::FilterRide, "{}", p.reason);
        let (from, to) = (p.out_start_ms as f64, (p.out_start_ms + p.out_fade_end_ms) as f64);
        let under: Vec<f32> = a.outro_bars.iter().filter(|b| (b.start_ms as f64) < to && b.start_ms as f64 + 1875.0 > from).map(|b| b.level_db).collect();
        assert!(under.iter().sum::<f32>() / under.len() as f32 >= -12.0, "over {under:?}: {}", p.reason);
    }

    /// The short blend across a tempo gap, after a melt: the next pair glows out instead, both songs crossing at equal power
    /// over two beats around an outgoing downbeat after its last line, the reverb ringing on, what is heard of the song
    /// within it.
    #[test]
    fn short_blend_glows_out_for_variety() {
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
        let s = AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..Default::default() };
        let p = plan(Some(&a), Some(&track(170.0)), 240_000, 240_000, &s);
        assert!(p.kind == TransitionKind::ReverbWash && p.reason.contains("afterglow"), "{}", p.reason);
        let exit = p.out_start_ms + (p.out_fade_start_ms + p.out_fade_end_ms) / 2;
        assert!(on_downbeat(&a, exit as f64) && exit >= 225_000, "{p:?}");
        assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "one crossing");
        assert!(p.reverb.is_some() && p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0, "{p:?}");
        check_skip(&p, &a, &track(170.0), 240_000);
    }

    /// Beats at 120 BPM from 120 ms, a bar on every fourth until beat `slip`, and `by` beats later after it.
    fn slipping(slip: i64, by: i64, beats: std::ops::Range<i64>) -> Vec<crate::types::Beat> {
        beats.map(|k| crate::types::Beat { at_ms: 120 + 500 * k, downbeat: (k - if k < slip { 0 } else { by }).rem_euclid(4) == 0, sure: true }).collect()
    }

    /// A song that drops two beats after its first bars: bars are counted from where they start around each place, and
    /// from the whole end's count where the stored starts are few or split.
    #[test]
    fn bars_are_counted_where_they_start_nearby() {
        let song = TrackAnalysis { intro_beats: slipping(20, 2, 0..100), ..track(120.0) };
        let bars = Bars::entering(&song, 500.0);
        let at = |k: i64| 120.0 + 500.0 * k as f64;
        assert_eq!((bars.from(at(0)), bars.before(at(5)), bars.near(at(3))), (at(0), at(4), at(4)));
        assert_eq!((bars.from(at(40)), bars.before(at(45)), bars.near(at(41))), (at(42), at(42), at(42)));
        assert_eq!((bars.back(at(46), 0), bars.back(at(46), 1), bars.back(at(46), 10)), (at(46), at(42), at(8)), "each bar back where it starts");
        let few = TrackAnalysis { intro_beats: slipping(0, 2, 40..47), ..track(120.0) };
        assert_eq!(Bars::entering(&few, 500.0).from(at(40)), at(40), "two starts do not move the count");
        let split = TrackAnalysis { intro_beats: (0..100).map(|k| crate::types::Beat { at_ms: 120 + 500 * k, downbeat: k % 2 == 0, sure: true }).collect(), ..track(120.0) };
        assert_eq!(Bars::entering(&split, 500.0).from(at(40)), at(40), "starts on every other beat do not choose");
        let between = TrackAnalysis { intro_beats: slipping(0, 2, 0..100).into_iter().map(|b| crate::types::Beat { at_ms: b.at_ms + 200, ..b }).collect(), ..track(120.0) };
        assert_eq!(Bars::entering(&between, 500.0).from(at(40)), at(40), "starts between the beats say nothing");
    }

    /// The music fills out two beats after a bar starts: the mix lands on the bar, not on the cue, once the bars there
    /// are known.
    #[test]
    fn an_intro_ending_off_the_bar_lands_on_it() {
        let a = TrackAnalysis { outro_beats: slipping(0, 0, 320..477), ..track(120.0) };
        for beats in [-1, 0, 1, 2] {
            let b = TrackAnalysis { intro_beats: slipping(0, 0, 0..120), intro_end_ms: 120 + 500 * (32 + beats), ..track(120.0) };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched(), "{beats}: {}", p.reason);
            let bar = p.wall_of_in_song((120 + 500 * 32 - p.in_start_ms) as f64);
            let k = (p.out_start_ms as f64 + p.out_song_ms(bar) - 120.0) / 2_000.0;
            assert!((k - k.round()).abs() < 0.02, "{beats} beats off: an incoming bar at {k:.2} outgoing bars, {}", p.reason);
        }
    }

    /// The bars of the two songs meet though the incoming one drops two beats before the mix lands, or the outgoing one
    /// does before it leaves.
    #[test]
    fn a_dropped_beat_does_not_put_the_bars_apart() {
        let steady = |outro: bool| if outro { slipping(0, 0, 320..477) } else { slipping(0, 0, 0..120) };
        for (name, out, inc) in [("incoming", steady(true), slipping(20, 2, 0..120)), ("outgoing", slipping(400, 2, 320..477), steady(false))] {
            let a = TrackAnalysis { outro_beats: out, ..track(120.0) };
            let b = TrackAnalysis { intro_beats: inc, ..track(120.0) };
            for s in [dj(), AutoMixSettings::default()] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                assert!(p.kind.beat_matched(), "{name}: {}", p.reason);
                let end = p.duration_ms as f64;
                let starts = |beats: &[crate::types::Beat], wall: &dyn Fn(i64) -> f64| -> Vec<f64> {
                    beats.iter().filter(|x| x.downbeat).map(|x| wall(x.at_ms)).filter(|t| (end - 10_000.0..=end + 100.0).contains(t)).collect()
                };
                let left = starts(&a.outro_beats, &|t| p.wall_of_out_song((t - p.out_start_ms) as f64));
                let came = starts(&b.intro_beats, &|t| p.wall_of_in_song((t - p.in_start_ms) as f64));
                // Over the last bars of the mix, where both are on the far side of the dropped beats.
                let both: Vec<f64> = came.into_iter().filter(|t| (left[0] - 30.0..=left[left.len() - 1] + 30.0).contains(t)).collect();
                // After a looped opening fewer are left.
                assert!(both.len() >= if p.in_loop.is_some() { 1 } else { 2 }, "{name}: bars on both sides, {left:?} {both:?}");
                assert!(both.iter().all(|t| left.iter().any(|x| (x - t).abs() <= 30.0)), "{name}: {left:?} against {both:?}, {}", p.reason);
            }
        }
    }

    #[test]
    fn a_downbeat_just_before_the_file_plays_from_the_first_sample() {
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
        let b = TrackAnalysis { silence_start_ms: 0, intro_beat_offset_ms: 60_000.0 / 170.0 - 11.0, intro_downbeat_phase: 3, ..track(170.0) };
        let s = AutoMixSettings { previous: Some(TransitionKind::FilterRide), ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
        assert_eq!(p.in_start_ms, 0);
    }

    /// Two bands that both drive, too far apart in tempo to lock: neither style sets one drummer against the other for longer
    /// than a hand-over takes, and the short blend does not melt one into the other.
    #[test]
    fn two_grooves_are_not_played_together() {
        let a = profiled(track(128.0), band);
        let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), band);
        for s in [dj_apart(), AutoMixSettings { max_transition_s: 8.0, ..dj_apart() }, AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(!p.reason.contains("melt") && moves::grooves_together(&p, &a, &b) <= GROOVES_FREE_S, "{p:?}");
        }
    }

    #[test]
    fn a_held_opening_releases_before_the_first_word() {
        let a = profiled(track(128.0), band);
        for first in [0, 2_000, 7_000, 12_000, 18_000] {
            let b = profiled(loose(TrackAnalysis {
                vocal_start_ms: first, vocal_end_ms: 225_000, ..track(170.0)
            }), band);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            if let Some(d) = p.held_back {
                assert!(p.in_start_ms as f64 + p.in_song_ms(d.at_ms as f64) <= first as f64, "first at {first}: {p:?}");
            }
        }
    }

    /// What counts as two grooves together: both songs in a bar with a beat, near each other in level. Not a beatless
    /// side, not one far under the other, and nothing of a locked mix.
    #[test]
    fn grooves_together_are_two_beats_near_in_level() {
        let (a, b) = (profiled(track(128.0), band), profiled(track(170.0), band));
        // Both at full for ten seconds, then the outgoing one gone.
        let mut p = blank(TransitionKind::MixRampFade, a.outro_bars[8].start_ms, b.intro_bars[0].start_ms, 10_000, String::new());
        (p.in_fade_start_ms, p.in_fade_end_ms) = (0, 0);
        (p.out_fade_start_ms, p.out_fade_end_ms) = (10_000, 10_000);
        assert!((moves::grooves_together(&p, &a, &b) - 10.0).abs() <= 0.2, "{}", moves::grooves_together(&p, &a, &b));
        let beatless = profiled(track(170.0), |i| BarProfile { pulse: 0.2, ..band(i) });
        assert_eq!(moves::grooves_together(&p, &a, &beatless), 0.0);
        let under = profiled(track(170.0), |i| BarProfile { level_db: -12.0, ..band(i) });
        assert_eq!(moves::grooves_together(&p, &a, &under), 0.0);
        p.kind = TransitionKind::BeatMatched;
        assert_eq!(moves::grooves_together(&p, &a, &b), 0.0);
    }

    /// An ending played out under the next song is left on low: under a full band it is not heard as a second groove;
    /// against an opening held back as far it is, and it is left out.
    #[test]
    fn an_ending_is_not_played_out_against_an_opening_as_quiet() {
        let a = profiled(track(128.0), band);
        let tail = |b: Option<&TrackAnalysis>| {
            let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 40_000, slows: None, loose: false, line: None, over: None };
            let mut p = blank(TransitionKind::MixRampFade, 224_000, 120, 4_000, String::new());
            play_out(&mut p, &a, b, room, &dj());
            p.out_tail.is_some()
        };
        assert!(tail(None));
        assert!(tail(Some(&profiled(track(170.0), band))));
        assert!(!tail(Some(&profiled(track(170.0), held_back))));
    }

    /// A live recording's opening talk to the crowd (voice, no band, the voice stopping as the band comes in) is not
    /// mixed over: the next song comes in where its band does, its singing taken from where it sings after that. An
    /// opening sung over no band, singing on as the band comes in, is part of the song.
    #[test]
    fn a_spoken_opening_is_left_out() {
        let opening = |voice_after: f32| move |i: usize| match i {
            0..=4 => BarProfile { level_db: -10.0, low_db: -30.0, pulse: 0.6, voice: 0.5, ..Default::default() },
            5..=12 => BarProfile { voice: voice_after, ..band(i) },
            _ => BarProfile { voice: 0.8, ..band(i) },
        };
        let a = profiled(track(128.0), band);
        let b = |voice_after: f32| profiled(TrackAnalysis { vocal_start_ms: 300, vocal_end_ms: 200_000, ..track(128.0) }, opening(voice_after));
        let spoken = b(0.0);
        let (band_at, sung_at) = (spoken.intro_bars[5].start_ms, spoken.intro_bars[13].start_ms);
        let p = plan(Some(&a), Some(&spoken), 240_000, 240_000, &dj());
        assert!(p.in_start_ms >= band_at - 1, "in at {}, the band from {band_at}: {p:?}", p.in_start_ms);
        assert_eq!(at_start(&spoken).0.vocal_start_ms, sung_at);
        let sung = b(0.6);
        assert_eq!(at_start(&sung).0.silence_start_ms, sung.silence_start_ms, "a sung opening stays");
    }

    #[test]
    fn a_quiet_synth_intro_reaches_the_kick_as_the_filters_open() {
        let edge = |db| Edge { levels: vec![db; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { tail: Some(edge(20)), ..track(172.0) };
        let mut b = TrackAnalysis { head: Some(edge(22)), ..track(125.0) };
        b.head.as_mut().unwrap().levels[..37].fill(48);
        let s = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, ..Default::default() };
        let mix = |b: &TrackAnalysis| plan(Some(&a), Some(b), 240_000, 240_000, &s);
        let p = mix(&b);
        assert_eq!(p.kind, TransitionKind::FilterRide, "{}", p.reason);
        assert!(p.in_delay_ms == 0 && p.duration_ms <= 12_000);
        assert!((p.in_start_ms + p.in_fade_end_ms - 7400).abs() <= Edge::LEVEL_MS);
        assert_eq!(p.in_high_pass.unwrap().end_ms, p.in_fade_end_ms);
        // A voice can itself be the attack, just inside the measured block: the last song is heard up to it, not less
        // and less over the quiet intro.
        let sung = mix(&TrackAnalysis { vocal_start_ms: 7430, vocal_end_ms: 90_000, ..b });
        let word = sung.in_delay_ms + 7430 - sung.in_start_ms;
        assert!((sung.out_fade_end_ms - word).abs() <= Edge::LEVEL_MS && sung.out_fade_start_ms > word - 2000, "the word at {word}: {sung:?}");
    }

    /// A song that fades out on the record, singing on: the next one is up by the time it has sunk, whatever it sings.
    /// Before, the last word was waited for far down in the fade.
    #[test]
    fn words_deep_in_a_fade_out_do_not_hold_up_the_next_song() {
        // Full until 225 s, then 2.5 dB a second down, a phrase in it louder now and then.
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        for (i, l) in tail.levels[225..].iter_mut().enumerate() {
            *l = 22 + i as u8 - if i % 20 > 14 { 7 } else { 0 };
        }
        let a = TrackAnalysis {
            tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500, mixramp_end_ms: 234_000, vocal_start_ms: 10_000, vocal_end_ms: 237_000, ..track(120.0)
        };
        let b = TrackAnalysis { head: Some(Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() }), lufs: -11.0, ..track(90.0) };
        let sunk = bridge::sinks_at(&a, bridge::SUNK_DB).unwrap();
        assert!((229_000..=231_500).contains(&sunk), "{sunk}");
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            let sag = bridge::sag(&p, &a, &b).unwrap();
            assert!(sag < 6.0, "{sag:.1} dB s under both songs: {p:?}");
        }
        // Down and staying there is a coda, not a fade, and a last chord is no fade either.
        let quiet = |from: usize, level: u8| {
            let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
            tail.levels[from..].fill(level);
            TrackAnalysis { tail: Some(tail), ..a.clone() }
        };
        assert_eq!(bridge::sinks_at(&quiet(225, 60), bridge::SUNK_DB), None);
        assert_eq!(bridge::sinks_at(&quiet(288, 90), bridge::SUNK_DB), None);
    }

    /// An ending that dies away before the next song is up is left some bars sooner, where the song still plays.
    #[test]
    fn a_dying_ending_is_left_before_it_sinks() {
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        tail.levels[255..].fill(58);
        let a = TrackAnalysis { tail: Some(tail), lufs: -11.0, ..track(120.0) };
        let b = TrackAnalysis { head: Some(Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() }), lufs: -11.0, ..track(90.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        let sag = bridge::sag(&p, &a, &b).unwrap();
        assert!(sag < 4.0, "{sag:.1} dB s under both songs: {p:?}");
        // A DJ has the next one hit within a breath of it.
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        let died = 180_000 + 255 * Edge::LEVEL_MS;
        assert!(p.out_start_ms + p.in_delay_ms <= died + 1_500, "{p:?}");
    }

    #[test]
    fn a_quiet_pickup_runs_under_the_last_line_without_moving_either_word() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = sung_bars(TrackAnalysis {
            vocal_start_ms: 20_000, vocal_end_ms: 233_900, stop_ms: 234_000,
            tail: Some(edge(30)), ..track(120.0)
        });
        let mut b = profiled(loose(TrackAnalysis {
            vocal_start_ms: 6200, vocal_end_ms: 230_000, head: Some(edge(42)), ..track(165.0)
        }), |i| if i < 4 { BarProfile { level_db: -18.0, ..band(i) } } else { band(i) });
        b.head.as_mut().unwrap().levels[..31].fill(72);
        {
            let s = AutoMixSettings::default();
            let mix = |b| plan(Some(&a), Some(b), 240_000, 240_000, &s);
            let p = mix(&b);
            let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
            assert!((234_200..=235_200).contains(&first), "first word at {first}: {p:?}");
            assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms);
            assert_eq!(p.in_start_ms, b.silence_start_ms);
            assert!(p.duration_ms <= (s.max_transition_s * 1000.0) as i64);
            // A word in the pickup still gets the stage to itself.
            let early = mix(&TrackAnalysis { vocal_start_ms: 400, ..b.clone() });
            assert!(early.out_start_ms + early.in_delay_ms + 400 - early.in_start_ms >= a.vocal_end_ms);
        }
        // On a slow last word, pitch tracking can stop at the attack.
        // The soft pickup can overlap it, the next singer cannot.
        let held = sung_bars(TrackAnalysis {
            vocal_start_ms: 20_000, vocal_end_ms: 231_300, stop_ms: 234_000,
            tail: Some(edge(30)), ..track(66.0)
        });
        let p = plan(Some(&held), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        let first = p.out_start_ms + p.in_delay_ms + b.vocal_start_ms - p.in_start_ms;
        assert!(p.out_start_ms + p.out_fade_start_ms >= held.stop_ms && first > held.stop_ms, "{p:?}");
    }

    /// An incoming song fading in from near silence: a handover starts that quiet head under the outgoing song, as far
    /// ahead as it brings the song in, so its music is heard at the exit (or from the mix's start), nothing skipped.
    #[test]
    fn a_quiet_head_starts_under_the_outgoing_song() {
        // Singing soon after its head, the outgoing song almost to its exit, so no ride keeps the voices apart; its first
        // bar hits, so a quick handover does.
        let quiet = |t: TrackAnalysis| profiled(TrackAnalysis { silence_start_ms: 1_000, mixramp_start_ms: 4_000, vocal_start_ms: 1_200, vocal_end_ms: 200_000, ..t }, band);
        let lined = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 233_000, ..track(128.0) };
        let (sung, _) = sung_until(1.5);
        let s = dj_unmatched();
        type Made = fn(&Pair) -> Option<Move>;
        let handover = |a: &TrackAnalysis, b: &TrackAnalysis, made: Made| {
            let mut p = made(&unmatched(a, b, &s)).expect("the opening hits").plan;
            moves::pre_roll(&mut p, b);
            p
        };
        let cases: [(_, _, Made); 2] = [(lined, quiet(track(170.0)), moves::echo_out), (sung, quiet(track(95.0)), moves::filter_out)];
        for (a, b, made) in cases {
            let p = handover(&a, &b, made);
            let heard_at_exit = p.in_start_ms + (p.out_fade_start_ms - p.in_delay_ms);
            assert!(p.in_start_ms <= 1_000 && (p.in_delay_ms == 0 || heard_at_exit >= b.mixramp_start_ms), "{p:?}");
            assert!(p.in_fade_start_ms <= p.in_delay_ms && p.in_fade_end_ms > p.in_fade_start_ms, "{p:?}");
        }
        // A filter-out: the incoming song bursts in as the outgoing one starts thinning, which plays its last two
        // bars out under it, filtered away.
        let p = handover(&sung_until(1.5).0, &quiet(track(95.0)), moves::filter_out);
        let hp = p.high_pass.expect(&p.reason);
        let bar = 4.0 * 60_000.0 / 128.0;
        assert!(p.in_delay_ms == 0 && p.out_fade_start_ms == 0 && hp.start_ms == 0 && hp.end_ms == p.out_fade_end_ms && (p.out_fade_end_ms as f64 - 2.0 * bar).abs() <= 1.0, "{p:?}");
    }

    /// An incoming song whose first bars are all but silent (under the audible level against the song): a
    /// handover brings it in where it is heard, those bars skipped like silence, not over them.
    #[test]
    fn moves_skip_an_inaudible_opening() {
        let opening = |i: usize| if i < 4 { BarProfile { level_db: -40.0, low_db: -70.0, pulse: 0.0, ..band(i) } } else { band(i) };
        let b = profiled(loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) }), opening);
        let heard = b.intro_bars[4].start_ms;
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 225_000, ..track(128.0) };
        for previous in [None, Some(TransitionKind::FilterRide)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { previous, ..dj_apart() });
            let up = p.in_start_ms + p.in_song_ms(p.in_fade_end_ms as f64).round() as i64;
            assert!((up - heard).abs() <= 1 && (0..=20).contains(&(up - p.in_start_ms)), "full gain at {up}, heard from {heard}: {p:?}");
        }
    }

    /// Confident keys a tritone apart: a beat-matched mix moves the incoming song a semitone into a key next to the
    /// outgoing one's, so it is not cut short as a clash, and glides it back after; not without a pitch-keeping stretch,
    /// and not for keys that already blend.
    #[test]
    fn clashing_keys_are_matched_by_a_key_shift() {
        let a = profiled(TrackAnalysis { key: camelot(0, false), key_confidence: 0.9, ..track(128.0) }, band);
        let b = profiled(TrackAnalysis { key: camelot(6, false), key_confidence: 0.9, ..track(128.0) }, band);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        let k = p.in_key.expect(&p.reason);
        let to = crate::automix::structure::transposed_key(b.key, k.semitones as i32);
        assert!(k.semitones.abs() == 1.0 && key_distance(a.key, to).is_some_and(|d| d <= 1), "{k:?}");
        assert!(k.ramp_ms > 0 && !p.reason.contains("keys far apart"), "{p:?}");
        let vari = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
        assert_eq!(vari.in_key, None, "{}", vari.reason);
        let near = profiled(TrackAnalysis { key: camelot(7, false), key_confidence: 0.9, ..track(128.0) }, band);
        assert_eq!(plan(Some(&a), Some(&near), 240_000, 240_000, &dj()).in_key, None);
    }

    /// Two bands tuned apart are brought together, on top of a change of key; not where one has no
    /// tuning, nor by a hair, nor in a gentle mix.
    #[test]
    fn two_bands_tuned_apart_are_brought_together() {
        let tuned = |pitch: usize, tuning: f32| profiled(TrackAnalysis { key: camelot(pitch, false), key_confidence: 0.9, head: Some(Edge { tuning, ..Edge::default() }), tail: Some(Edge { tuning, ..Edge::default() }), ..track(128.0) }, band);
        let by = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s).in_key.map(|k| (f64::from(k.semitones) * 100.0).round() as i32);
        assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &dj()), Some(35));
        assert_eq!(by(&tuned(0, 0.4), &tuned(0, -0.4), &dj()), Some(80), "in one key, each by its own tuning");
        let keyed = by(&tuned(0, 0.01), &tuned(6, 0.01), &dj()).expect("a change of key");
        assert_eq!(by(&tuned(0, 0.31), &tuned(6, 0.01), &dj()), Some(keyed + 30));
        assert_eq!(by(&tuned(0, 0.3), &tuned(0, 0.0), &dj()), None, "no tuning to go by");
        assert_eq!(by(&tuned(0, 0.3), &tuned(0, 0.25), &dj()), None);
        assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &AutoMixSettings::default()), None);
        assert_eq!(by(&tuned(0, 0.25), &tuned(0, -0.1), &AutoMixSettings { keep_pitch: false, ..dj() }), None);
    }

    /// Where the outgoing song sings almost to its exit and the next one almost from its start, no ride keeps the two
    /// voices apart: the outgoing song echoes out instead, but only onto an opening that hits:
    /// on a downbeat after the last line its lows go and its last beat rings on in band-limited repeats while it
    /// falls, and the incoming music starts on that downbeat (its start delayed to it, nothing of it skipped), rising as
    /// it falls, the repeats held down under its voice. Onto a soft opening the quick move is heard as a cut: it fades.
    #[test]
    fn quick_exits_only_onto_a_hit() {
        let beat: f64 = 60_000.0 / 128.0;
        let a = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 233_000, ..track(128.0) };
        let drifting = TrackAnalysis { stability: 0.3, outro_stability: 0.3, ..a.clone() };
        let sings_soon = |t: TrackAnalysis| TrackAnalysis { vocal_start_ms: 150, vocal_end_ms: 200_000, ..t };
        let hits = |bpm: f64| profiled(sings_soon(track(bpm)), band);
        let soft = profiled(sings_soon(track(170.0)), |i| BarProfile { level_db: -12.0, pulse: 0.2, ..band(i) });
        for (a, b, grid) in [(a.clone(), hits(170.0), true), (drifting, hits(128.0), false)] {
            let p = moves::echo_out(&unmatched(&a, &b, &dj_unmatched())).expect("the opening hits").plan;
            check_skip(&p, &a, &b, 240_000);
            let echo = p.echo.expect(&p.reason);
            let exit = p.out_start_ms as f64 + p.out_fade_start_ms as f64;
            assert!(on_downbeat(&a, exit) && exit - beat >= a.vocal_end_ms as f64, "{p:?}");
            assert_eq!((echo.delay_ms, p.in_delay_ms), (beat.round() as i64, p.out_fade_start_ms), "{p:?}");
            assert_eq!(p.in_start_ms, 120, "B from its first downbeat: {p:?}");
            let fall = (p.out_fade_end_ms - p.out_fade_start_ms) as f64;
            assert!(if grid { (fall - beat).abs() < 1.0 } else { (fall - 4.0 * beat).abs() < 1.0 }, "{p:?}");
            assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "B rises as A falls: {p:?}");
            let (send, band, duck) = (echo.send.expect("a send window"), echo.band.expect("band-limited"), echo.duck.expect("ducked"));
            // Held down from half a beat before the incoming voice, which starts as it comes in.
            assert!(send.end_ms as f64 <= p.out_fade_end_ms as f64 + 1.0 && band.low_hz >= 150.0 && duck.at_ms as f64 >= p.in_delay_ms as f64 - 0.5 * beat - 1.0, "{echo:?}");
            assert!(p.high_pass.is_some_and(|h| h.from_hz < 100.0 && h.to_hz > 1_000.0), "{p:?}");
        }
        let p = plan(Some(&a), Some(&soft), 240_000, 240_000, &dj_unmatched());
        assert!(!matches!(p.kind, TransitionKind::EchoOut | TransitionKind::FilterOut), "{}", p.reason);
    }

    #[test]
    fn a_glide_to_a_quieter_pickup_keeps_the_only_line() {
        use crate::automix::mixer::{deck_gains, outgoing_fader};
        let n = Edge::LEVELS;
        let a = TrackAnalysis {
            duration_ms: 240_000, lufs: -11.0, vocal_start_ms: 232_500, vocal_end_ms: 233_400,
            tail: Some(Edge { levels: vec![22; n], ..Default::default() }), ..Default::default()
        };
        let mut b = TrackAnalysis {
            duration_ms: 240_000, lufs: -18.0, head: Some(Edge { levels: vec![36; n], parts: vec![180; 4 * n], ..Default::default() }),
            ..Default::default()
        };
        let s = AutoMixSettings { match_loudness: true, ..dj() };
        let mut p = blank(TransitionKind::ReverbWash, 230_000, 0, 5_500, String::new());
        p.fade_curve = FadeCurve::SineSquared;
        p.in_delay_ms = 1_480;
        p.in_fade_start_ms = p.in_delay_ms;
        p.in_fade_end_ms = 1_500;
        p.out_fade_start_ms = 1_500;
        p.in_gain_db = loudness_gap(&a, &b);
        let before = p.clone();
        assert!(outgoing_fader(&p)(3_400.0) >= 0.5 && deck_gains(&p)(3_400.0).0 < 0.5);
        hold_switch_line(&mut p, &a, &b, &s);
        assert!(deck_gains(&p)(3_400.0).0 >= 0.5);
        assert_eq!(p, TransitionPlan { out_fade_start_ms: 3_400, in_gain_db: 6.0, ..before.clone() });
        b.head.as_mut().unwrap().parts[ear::VOICE * n + 4..].fill(32);
        let mut clash = before.clone();
        hold_switch_line(&mut clash, &a, &b, &s);
        assert_eq!(clash, before);
    }

    #[test]
    fn a_restored_stop_yields_the_mids_only_where_both_leads_meet() {
        use crate::types::{Reverb, Window};
        let n = Edge::LEVELS;
        let edge = Edge { levels: vec![24; n], parts: vec![24; 4 * n], ..Default::default() };
        let a = TrackAnalysis {
            duration_ms: 200_400, silence_end_ms: 200_400, stop_ms: 200_350, lufs: -15.0,
            tail: Some(edge.clone()), ..Default::default()
        };
        let mut b = TrackAnalysis {
            duration_ms: 180_000, lufs: -12.0, vocal_start_ms: 2_500, vocal_end_ms: 19_000, head: Some(edge), ..Default::default()
        };
        let mut p = blank(TransitionKind::ReverbWash, 196_000, 0, 8_000, String::new());
        p.in_gain_db = loudness_gap(&a, &b);
        p.in_fade_end_ms = 2_500;
        p.out_fade_start_ms = 3_800;
        p.out_fade_end_ms = 4_000;
        p.bass_swap = Some(BassSwap { at_ms: 3_900 - DECLICK_MS as i64, len_ms: 100, cut_hz: BASS_CUT_HZ });
        p.reverb = Some(Reverb {
            send: Window { start_ms: 2_000, end_ms: 4_000 }, decay_s: 4.0, wet_db: 0.0, low_cut_hz: 250.0,
            freeze_ms: 0, phrase_db: None, landing_db: None, fill_break: false,
        });
        let play = |b: &TrackAnalysis, s: &AutoMixSettings| {
            let mut wash = p.clone();
            finish_wash(&mut wash, &a, b, 200_000, s);
            assert_eq!(wash.out_start_ms + wash.out_fade_end_ms, a.duration_ms);
            wash
        };
        let mut wash = play(&b, &dj());
        let mid = wash.out_eq.take().unwrap().mid.unwrap();
        assert_eq!((mid.window.start_ms, mid.window.end_ms, mid.db), (2_500, 3_800, MIDS_DOWN_DB));
        assert_eq!(play(&b, &AutoMixSettings { filter_effects: false, ..dj() }), wash);
        b.head.as_mut().unwrap().parts.fill(180);
        assert_eq!(play(&b, &dj()), wash);
    }

    #[test]
    fn only_a_short_wash_at_a_truncated_stop_moves_as_a_whole() {
        let a = TrackAnalysis {
            duration_ms: 200_339, silence_end_ms: 200_339, stop_ms: 200_300, mixramp_end_ms: 200_200, lufs: -11.0,
            bpm: 120.0, outro_bpm: 120.0, vocal_start_ms: 20_000, vocal_end_ms: 180_000,
            tail: Some(Edge { levels: vec![22; Edge::LEVELS], ..Default::default() }), ..Default::default()
        };
        let s = dj();
        let original = search::planned(Some(&a), Some(&a), 200_000, 200_000, &s, Search::Playback, None).plan;
        assert_eq!((original.kind, original.out_start_ms + original.out_fade_end_ms), (TransitionKind::ReverbWash, 200_000));
        let mut told = Offers::default();
        let p = plan_telling(Some(&a), Some(&a), 200_000, 200_000, &s, Some(&mut told));
        assert_eq!(p, TransitionPlan { out_start_ms: original.out_start_ms + 339, ..original.clone() });
        let chosen: Vec<_> = told.list.iter().filter(|o| o.chosen).map(|o| o.out_start_ms).collect();
        assert_eq!(chosen, [p.out_start_ms]);

        let stays = |change: fn(&mut TrackAnalysis, &mut TransitionPlan)| {
            let (mut row, mut mix) = (a.clone(), original.clone());
            change(&mut row, &mut mix);
            let before = mix.clone();
            finish_wash(&mut mix, &row, &a, 200_000, &s);
            assert_eq!(mix, before);
        };
        stays(|a, _| a.stop_ms = 199_900);
        stays(|a, _| a.stop_ms = 0);
        stays(|a, _| a.silence_end_ms = 200_200);
        stays(|a, _| a.exit_ms = 198_000);
        stays(|a, _| a.tail = None);
        stays(|a, _| a.tail.as_mut().unwrap().levels[Edge::LEVELS - 2] = 180);
        stays(|a, _| a.outro_beats.push(crate::types::Beat { at_ms: 199_980, downbeat: true, sure: true }));
        stays(|a, _| a.last_drop_ms = 199_900);
        stays(|a, _| a.vocal_end_ms = 200_300);
        stays(|a, _| (a.duration_ms, a.silence_end_ms, a.stop_ms) = (200_500, 200_500, 200_500));
        stays(|_, p| p.out_start_ms -= 1);
        stays(|_, p| p.tempo_ratio = 1.01);
        stays(|_, p| p.kind = TransitionKind::BeatMatched);
        for stated in [0, 199_000, 200_100, 200_339, 201_000] {
            let chosen = plan(Some(&a), Some(&a), stated, 200_000, &s);
            assert_eq!(chosen, search::planned(Some(&a), Some(&a), stated, 200_000, &s, Search::Playback, None).plan);
        }
    }

    /// A song whose music runs to its last second: a reverb wash still plays out inside it, leaving early enough for its
    /// tail, not past the end where the mix would be squeezed to fit.
    #[test]
    fn a_wash_fits_a_song_played_to_its_end() {
        let far = loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) });
        let a = profiled(TrackAnalysis { silence_end_ms: 240_000, mixramp_end_ms: 240_000, ..track(128.0) }, band);
        let calm = profiled(far, |_| BarProfile { level_db: -10.0, low_db: -20.0, pulse: 0.6, voice: 0.0, ..Default::default() });
        let p = plan(Some(&a), Some(&calm), 240_000, 240_000, &after(TransitionKind::FilterRide));
        assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
        check_skip(&p, &a, &calm, 240_000);
    }

    /// A loud song far off in tempo washes out in a reverb into a calmer one, and the DJ never stops it like a record.
    #[test]
    fn a_wash_where_it_fits() {
        let far = loose(TrackAnalysis { key: camelot(6, false), ..track(170.0) });
        let (a, hit) = (profiled(track(128.0), band), profiled(far.clone(), band));
        let p = plan(Some(&a), Some(&hit), 240_000, 240_000, &after(TransitionKind::FilterRide));
        assert!(p.brake.is_none() && p.kind != TransitionKind::Brake, "{}", p.reason);
        let calm = profiled(far, |_| BarProfile { level_db: -10.0, low_db: -20.0, pulse: 0.6, voice: 0.0, ..Default::default() });
        let p = plan(Some(&a), Some(&calm), 240_000, 240_000, &after(TransitionKind::FilterRide));
        assert_eq!(p.kind, TransitionKind::ReverbWash, "{}", p.reason);
        assert!(p.reverb.is_some_and(|r| r.send.end_ms <= p.out_fade_end_ms && r.low_cut_hz >= 150.0) || p.out_fade_end_ms - p.in_delay_ms >= 2_500, "the old song goes on over it: {p:?}");
    }

    /// An opening a little off the tempo of the rest of its song still loops: the loop takes the length of the outgoing
    /// bars, every round of it on the beat, and the song goes on from it on the beat.
    #[test]
    fn a_looped_opening_is_fitted_to_the_bars_over_it() {
        use crate::types::Beat;
        let b_at = |k: i64| 120.0 + if k < 16 { k as f64 * 497.0 } else { 16.0 * 497.0 + (k - 16) as f64 * 500.0 };
        let beats = |n: std::ops::Range<i64>, at: &dyn Fn(i64) -> f64| n.map(|k| Beat { at_ms: at(k).round() as i64, downbeat: k % 4 == 0, sure: true }).collect::<Vec<_>>();
        let a = TrackAnalysis { outro_beats: beats(356..476, &|k| 120.0 + 500.0 * k as f64), ..track(120.0) };
        let alike = profiled(track(120.0), |i| BarProfile { repeat1: Some(0.95), repeat4: Some(0.95), repeat8: Some(0.95), ..band(i) });
        let b = TrackAnalysis { intro_beats: beats(0..120, &b_at), drop_ms: b_at(16) as i64, drop_runup_tonal_db: -6.0, ..alike };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        let l = p.in_loop.expect(&p.reason);
        assert!((l.ms % 1_000).min(1_000 - l.ms % 1_000) <= 2, "whole outgoing bars: {l:?}");
        let over = (l.ms * (l.repeats as i64 + 1)) as f64;
        let mut heard = 0;
        for x in &b.intro_beats {
            let song = (x.at_ms - p.in_start_ms) as f64;
            let at = p.wall_of_in_song(song);
            if song < -5.0 || at > p.duration_ms as f64 {
                continue;
            }
            let rounds = if at < l.ms as f64 - 100.0 { l.repeats as i64 + 1 } else { 1 };
            for at in (0..rounds).map(|r| at + (r * l.ms) as f64).filter(|at| rounds > 1 || *at >= over - 1.0) {
                let out = p.out_start_ms as f64 + p.out_song_ms(at);
                let off = a.outro_beats.iter().map(|y| (y.at_ms as f64 - out).abs()).fold(f64::MAX, f64::min);
                assert!(off <= 20.0, "a beat {off:.0} ms off at {at:.0} of {}: {}", p.duration_ms, p.reason);
                heard += 1;
            }
        }
        assert!(heard >= 30, "{heard} beats: {}", p.reason);
    }

    /// A synth opening with no beat to follow, then the drums: the beat counts back through it, so the opening plays under
    /// the old song and the drums come in as that one goes. Beats heard in it off the count say it is at a tempo of its
    /// own.
    #[test]
    fn drums_come_in_where_the_old_song_goes_after_an_opening_without_a_beat() {
        use crate::types::Beat;
        let beat = |k: i64| Beat { at_ms: 120 + 500 * k, downbeat: k % 4 == 0, sure: true };
        let a = TrackAnalysis { outro_beats: (356..476).map(beat).collect(), ..profiled(track(120.0), band) };
        // The drums from 12.12 s; the grid of the opening not trusted.
        let from = 24;
        let opening = |heard: Vec<Beat>| TrackAnalysis {
            intro_beats: heard.into_iter().chain((from..100).map(beat)).collect(), intro_end_ms: beat(from).at_ms, bpm_confidence: 0.2, intro_bpm_confidence: 0.2, stability: 0.1, intro_stability: 0.1,
            ..profiled(track(120.0), band)
        };
        for heard in [vec![], vec![beat(0), beat(2)]] {
            let b = opening(heard);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched() && p.reason.contains("in at the end of the intro"), "{}", p.reason);
            let drums = p.wall_of_in_song((beat(from).at_ms - p.in_start_ms) as f64);
            assert!((drums - swap_at(&p) as f64).abs() < 60.0, "the drums at {drums}, the bass at {}: {}", swap_at(&p), p.reason);
            assert!(p.in_start_ms < beat(from).at_ms - 8 * 500, "the opening is heard: {}", p.reason);
        }
        let off = opening(vec![Beat { at_ms: 370, ..beat(0) }, Beat { at_ms: 1_390, ..beat(2) }]);
        assert!(!counts_back(&off, beat(from).at_ms, 500.0) && counts_back(&opening(vec![beat(1)]), beat(from).at_ms, 500.0));
    }

    /// Neither key is sure, but the notes are: a long mix only where they do not rub.
    #[test]
    fn notes_that_rub_keep_a_mix_short_whatever_the_keys() {
        // C major, and the same twelve notes a tritone up.
        let c = [1.0f32, 0.1, 0.6, 0.1, 0.8, 0.5, 0.1, 0.9, 0.1, 0.6, 0.1, 0.4];
        let up = |by: usize| (0..12).map(|i| c[(i + 12 - by) % 12]).collect::<Vec<f32>>();
        let edge = |harmony: Vec<f32>| Some(crate::types::Edge { harmony, ..Default::default() });
        let unsure = |head: Vec<f32>| TrackAnalysis { key_confidence: 0.2, head: edge(head), tail: edge(up(0)), ..profiled(track(120.0), band) };
        let a = unsure(up(0));
        assert_eq!((camelot_dist(&a, &unsure(up(0))), camelot_dist(&a, &unsure(up(7))), camelot_dist(&a, &unsure(up(6)))), (None, None, Some(KEY_FAR)));
        assert_eq!(camelot_dist(&a, &unsure(vec![0.29; 12])), None, "drums rub with nothing");
        let long = plan(Some(&a), Some(&unsure(up(0))), 240_000, 240_000, &dj());
        let short = plan(Some(&a), Some(&unsure(up(6))), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
        assert!(short.reason.contains(KEYS_FAR) && short.duration_ms < long.duration_ms, "{} against {}", short.reason, long.reason);
        // Moved together, they need not be.
        let moved = plan(Some(&a), Some(&unsure(up(6))), 240_000, 240_000, &dj());
        assert!(moved.in_key.is_some_and(|k| k.semitones.abs() == 1.0) && moved.duration_ms == long.duration_ms, "{}", moved.reason);
    }

    /// A guitar opening whose singer comes in on a pickup to the landing: nobody sings over the old singer yet, and it
    /// plays whole.
    #[test]
    fn an_opening_played_not_sung_keeps_its_body() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..track(120.0) });
        let sings = 120 + 8 * 2_000 - 900;
        let b = sung_bars(TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 120 + 8 * 2_000, ..track(120.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.vocal_duck.is_none(), "{:?}: {}", p.vocal_duck, p.reason);
    }

    /// Into a slower song over a short mix: the outgoing tempo is ridden down before it, a percent a bar, and the next song
    /// plays at its own from its first beat. Over a long mix it bends inside.
    #[test]
    fn a_short_mix_has_its_tempo_change_before_it() {
        let a = profiled(track(128.0), band);
        let b = profiled(track(120.0), band);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 8.0, ..dj() });
        let g = p.out_glide.expect(&p.reason);
        assert!(p.kind.beat_matched() && p.bend.is_none() && (p.tempo_ratio - 1.0).abs() < 1e-9, "{}", p.reason);
        assert!((g.to - 120.0 / 128.0).abs() < 1e-9 && p.in_delay_ms == g.window.end_ms, "{g:?}: {}", p.reason);
        let bars = (g.window.end_ms - g.window.start_ms) as f64 / bar_ms(&a);
        assert!((1.0 - g.to) * 100.0 / bars <= RIDE_PCT_PER_BAR + 0.01, "{bars:.1} bars of glide");
        let near = profiled(track(125.0), band);
        let p = plan(Some(&a), Some(&near), 240_000, 240_000, &dj());
        assert!(p.out_glide.is_none() && p.bend.is_some(), "{}", p.reason);
    }

    /// A long opening nothing marks but the voice at its end: a DJ has the voice come in as the old song goes.
    #[test]
    fn a_dj_lands_on_the_first_sung_line() {
        let a = profiled(track(120.0), band);
        let sings = 120 + 16 * 2_000;
        let b = TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 0, ..profiled(track(120.0), band) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("in where it starts to sing"), "{}", p.reason);
        let voice = p.wall_of_in_song((sings - p.in_start_ms) as f64);
        assert!((voice - swap_at(&p) as f64).abs() < 50.0, "the bass is handed over at {} as the voice comes at {voice}", swap_at(&p));
        assert!(p.duration_ms >= 30_000, "the opening under the ending: {}", p.reason);
    }

    /// A two-bar opening, half sung as far as the detector can tell, then a singer, under a song that sings to its end: they
    /// mix all the same, and one of the two is heard at a time.
    #[test]
    fn a_song_sung_from_its_start_goes_under_one_sung_to_its_end() {
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 235_800, ..track(120.0) });
        let mut b = sung_bars(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, intro_end_ms: 4_120, ..track(120.0) });
        b.intro_bars[..2].iter_mut().for_each(|x| x.voice = 0.4);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        assert!((p.vocal_duck.is_some() || p.held_back.is_some()) && moves::lead_overlap(&p, &a, &b) <= 2.0, "{}", p.reason);
        // With the words' times known, none is sung over another.
        let words = |from: i64, to: i64| vec![crate::types::VocalSpan { start_ms: from, end_ms: to }];
        let (a, b) = (TrackAnalysis { vocals: words(10_000, 235_800), ..a }, TrackAnalysis { vocals: words(120, 200_000), ..b });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(moves::lead_overlap(&p, &a, &b) < 0.5, "{}", p.reason);
    }

    /// A band that drifts (its beats pushed and pulled up to 60 ms around one tempo) into a steady song: one ratio
    /// would leave the beats apart, so the incoming tempo follows them beat by beat, every beat of the mix within 20 ms
    /// of its partner, in both styles; a beat missed from one list is filled in, and the pairing holds.
    #[test]
    fn a_drifting_band_is_followed_beat_by_beat() {
        use crate::types::Beat;
        let beat = 60_000.0 / 120.0;
        let grid = |from: f64, to: f64, drift: f64| -> Vec<Beat> {
            let (k0, k1) = (((from - 120.0) / beat).ceil() as i64, ((to - 120.0) / beat).floor() as i64);
            (k0..=k1).map(|k| Beat { at_ms: (120.0 + k as f64 * beat + drift * (std::f64::consts::TAU * k as f64 / 60.0).sin()).round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
        };
        let a = TrackAnalysis { outro_beats: grid(178_000.0, 238_000.0, 60.0), ..track(120.0) };
        let b = TrackAnalysis { intro_beats: grid(100.0, 60_000.0, 0.0), ..track(120.0) };
        let fixed = AutoMixSettings { max_tempo_change_pct: 0.0, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &fixed);
        assert!(p.in_rates.iter().chain(&p.out_rates).all(|r| r.speed == 1.0), "{}", p.reason);
        for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            assert!(!p.in_rates.is_empty() && p.reason.contains("locked beat by beat"), "{:?}: {}", s.style, p.reason);
            let mut paired = 0;
            for x in &a.outro_beats {
                let at = (x.at_ms - p.out_start_ms) as f64;
                if !(0.0..=p.duration_ms as f64).contains(&at) {
                    continue;
                }
                // Its partner: the incoming beat the outgoing one is heard against.
                let partner = b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min);
                assert!(partner <= 20.0, "{:?}: the beat at {} ms is {partner:.1} ms from its partner", s.style, x.at_ms);
                paired += 1;
            }
            assert!(paired >= 8, "{paired} beats in the mix");
            check_skip(&p, &a, &b, 240_000);
        }
        let dropped: Vec<Beat> = b.intro_beats.iter().enumerate().filter(|(i, _)| i % 7 != 3).map(|(_, x)| *x).collect();
        let p = plan(Some(&a), Some(&TrackAnalysis { intro_beats: dropped, ..b.clone() }), 240_000, 240_000, &dj());
        assert!(p.reason.contains("locked beat by beat"), "{}", p.reason);
    }

    /// The moment a place of either song is heard, against the place heard at that moment: at one speed, through a ramp, a
    /// bend, a glide, speeds of its own, and after a wait.
    #[test]
    fn places_and_moments_agree() {
        use crate::types::{Bend, Glide, Rate, Window};
        let whole = TransitionPlan { tempo_ratio: 1.07, ..blank(TransitionKind::BeatMatched, 0, 0, 20_000, String::new()) };
        let knots = |v: &[(f64, f64)]| v.iter().map(|&(at_ms, speed)| Rate { at_ms, speed }).collect::<Vec<_>>();
        let plans = [
            whole.clone(),
            TransitionPlan { tempo_ramp_ms: 4_000, in_delay_ms: 700, ..whole.clone() },
            TransitionPlan { bend: Some(Bend { start_ms: 8_000, end_ms: 12_000 }), ..whole.clone() },
            TransitionPlan { bend: Some(Bend { start_ms: 8_000, end_ms: 8_000 }), ..whole.clone() },
            TransitionPlan { out_glide: Some(Glide { window: Window { start_ms: 2_000, end_ms: 9_000 }, to: 0.93 }), ..whole.clone() },
            TransitionPlan { in_rates: knots(&[(0.0, 1.1), (5_000.0, 1.1), (5_000.0, 0.9), (9_000.0, 0.97)]), out_rates: knots(&[(1_000.0, 1.0), (6_000.0, 1.04)]), in_delay_ms: 450, ..whole },
        ];
        for p in &plans {
            for ms in (0..30_000).step_by(37).map(f64::from) {
                let at = p.wall_of_in_song(p.in_song_ms(ms));
                assert!((p.in_song_ms(at) - p.in_song_ms(ms)).abs() < 1e-6 && (at - ms).abs() < 1e-6 || ms <= p.in_delay_ms as f64 && at == 0.0, "{at} not {ms}: {p:?}");
                let at = p.wall_of_out_song(p.out_song_ms(ms));
                assert!((at - ms).abs() < 1e-6, "{at} not {ms}: {p:?}");
            }
        }
    }

    /// Beats from `from` to `to` ms at 120 BPM, each pushed `drift(k)` ms; a bar every four from 120 ms.
    fn beats_at(from: f64, to: f64, drift: impl Fn(i64) -> f64) -> Vec<crate::types::Beat> {
        let beat = 500.0;
        let (k0, k1) = (((from - 120.0) / beat).ceil() as i64, ((to - 120.0) / beat).floor() as i64);
        (k0..=k1).map(|k| crate::types::Beat { at_ms: (120.0 + k as f64 * beat + drift(k)).round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
    }

    #[test]
    fn dj_can_resolve_the_last_chord_on_the_incoming_tonic() {
        let n = Edge::LEVELS;
        let mut parts = vec![28; 4 * n];
        parts[ear::VOICE * n..].fill(120);
        let edge = Edge { levels: vec![20; n], bass_percent: vec![30; n], mids: vec![26; n], highs: vec![32; n], parts, ..Default::default() };
        let mut a = profiled(track(120.0), |_| BarProfile { chord: 32, pulse: 1.0, ..Default::default() });
        let mut b = profiled(track(120.0), |_| BarProfile { chord: 1, pulse: 1.0, ..Default::default() });
        a.tail = Some(edge.clone());
        a.outro_beats = beats_at(180_000., 238_000., |_| 0.);
        b.head = Some(edge);
        b.intro_beats = beats_at(0., 60_000., |_| 0.);
        let play = |b: &TrackAnalysis| plan(Some(&a), Some(b), a.duration_ms, b.duration_ms, &dj());
        let p = play(&b);
        assert!(p.reason.contains("dominant resolves"), "{p:?}");
        assert!(story::resolution(&p, &a, &b) > 0.0);
        for bar in &mut b.intro_bars { bar.chord = 0; }
        assert!(!play(&b).reason.contains("dominant resolves"));
    }

    #[test]
    fn drift_corrections_observe_the_tempo_limit() {
        let b = TrackAnalysis { intro_beats: beats_at(0., 60_000., |_| 0.), ..track(120.) };
        // The first pair uses varispeed. The second meets halfway with
        // pitch preserved. Both still need to follow the live drummer.
        for (bpm, keep_pitch) in [(122., false), (124., true)] {
            let beat = 60_000. / bpm;
            let mut a = track(bpm);
            a.outro_beats = (300..500).map(|k| crate::types::Beat {
                at_ms: (120. + k as f64 * beat + 30. * (std::f64::consts::TAU * k as f64 / 60.).sin()).round() as i64,
                downbeat: k % 4 == 0, sure: true,
            }).filter(|x| (178_000..=238_000).contains(&x.at_ms)).collect();
            let s = AutoMixSettings { max_tempo_change_pct: if keep_pitch { 2. } else { 10. }, keep_pitch, ..dj() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.kind.beat_matched() && !p.in_rates.is_empty(), "{}", p.reason);
            assert_eq!(p.out_glide.is_some(), keep_pitch, "{}", p.reason);
            assert!(p.in_rates.iter().chain(&p.out_rates).all(|r| (0.98..=1.02).contains(&r.speed)), "{}", p.reason);
        }
    }

    #[test]
    fn a_short_grid_must_also_hold_where_the_two_songs_keep_playing() {
        let a = TrackAnalysis { outro_beats: beats_at(210_000., 240_000., |_| 0.), ..track(120.) };
        let b = TrackAnalysis { intro_beats: beats_at(0., 30_000., |i| if i >= 24 { 150. } else { 0. }), ..track(120.) };
        let run = TrackAnalysis { outro_beats: a.outro_beats[..24].to_vec(), ..track(120.) };
        let mut mix = blank(TransitionKind::BeatMatched, 210_000, 0, 30_000, String::new());
        (mix.in_fade_end_ms, mix.out_fade_start_ms) = (1000, 24_000);
        assert!(outside_grid_cost(&mix, (&run, &b), (&a, &b), DJ_DRIFT_LIMIT) > 0.);
        assert_eq!(outside_grid_cost(&mix, (&a, &b), (&a, &b), DJ_DRIFT_LIMIT), 0., "count the same disagreement once");
        mix.out_fade_start_ms = 9_000;
        mix.out_fade_end_ms = 12_000;
        assert_eq!(outside_grid_cost(&mix, (&run, &b), (&a, &b), DJ_DRIFT_LIMIT), 0., "the drums are gone by then");
    }

    #[test]
    fn a_loose_beat_rules_out_extra_acceleration_only_where_the_drums_play() {
        let drums = || Edge { parts: vec![20; Edge::LEVELS * 4], ..Edge::default() };
        let mut a = TrackAnalysis { outro_beats: beats_at(210_000., 240_000., |_| 0.), tail: Some(drums()), ..track(120.) };
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(160);
        let mut b = TrackAnalysis {
            intro_beats: beats_at(0., 30_000., |i| if i >= 24 { 150. } else { 0. }),
            head: Some(drums()), ..track(120.)
        };
        let mut mix = blank(TransitionKind::BeatMatched, 210_000, 0, 30_000, String::new());
        (mix.in_fade_end_ms, mix.out_fade_start_ms) = (1000, 24_000);
        assert!(!room_to_accelerate(mix.clone(), &a, &b, DJ_DRIFT_LIMIT));
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        assert!(room_to_accelerate(mix, &a, &b, DJ_DRIFT_LIMIT));
    }

    /// The incoming song's beats run 0.7 % slower than its grid and few of them fall on attacks: a mix on it is held to
    /// all its beats, not let through unchecked, which drifted a real mix 100 ms apart.
    #[test]
    fn few_attacks_still_hold_the_lock() {
        let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |_| 0.0), ..track(120.0) };
        let slow: Vec<crate::types::Beat> = beats_at(100.0, 60_000.0, |k| 3.5 * k as f64).into_iter().enumerate().map(|(i, x)| crate::types::Beat { sure: i % 8 == 0, ..x }).collect();
        let b = TrackAnalysis { intro_beats: slow, ..track(120.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        if p.kind.beat_matched() {
            // Every incoming beat heard while the outgoing song's beats run.
            let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
            let worst = b.intro_beats.iter().filter_map(|y| {
                let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
                (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
            }).fold(0.0, f64::max);
            assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
        }
    }

    /// A soft ending that falls 45 ms behind its grid and stays there: each beat alone is near enough for one with no
    /// attack, but the mix must not drag behind the next song from end to end.
    #[test]
    fn soft_beats_do_not_all_drag_behind() {
        let late = beats_at(178_000.0, 238_000.0, |k| 45.0 * ((k - 400) as f64 / 8.0).clamp(0.0, 1.0));
        let soft = |x: crate::types::Beat| crate::types::Beat { sure: false, ..x };
        let a = TrackAnalysis { outro_beats: late.into_iter().map(soft).collect(), ..track(120.0) };
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() }] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            if !p.kind.beat_matched() {
                continue;
            }
            let from = p.in_loop.map_or(p.in_heard_ms(), |l| p.in_delay_ms + l.ms * (l.repeats as i64 + 1));
            let apart: Vec<f64> = a.outro_beats.iter().filter_map(|x| {
                let at = p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64);
                (from as f64..p.duration_ms as f64).contains(&at).then(|| b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
            }).collect();
            let usual = apart.iter().sum::<f64>() / apart.len().max(1) as f64;
            assert!(usual <= 20.0, "beats usually {usual:.0} ms apart: {}", p.reason);
        }
    }

    /// The band stops at 218 s and closes quietly, each beat a little slower: those bars have no strong pulse, but the
    /// grid from before the stop does not fit them.
    #[test]
    fn a_quiet_ending_that_slows_down_is_not_mixed_on_the_old_grid() {
        let mut beats = beats_at(178_000.0, 218_000.0, |_| 0.0);
        let mut at = 221_300.0;
        for k in 0..28 {
            beats.push(crate::types::Beat { at_ms: at as i64, downbeat: k % 4 == 0, sure: true });
            at += 560.0 + 4.0 * k as f64;
        }
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let mut a = profiled(TrackAnalysis { outro_beats: beats, ..track(120.0) }, band);
        for bar in a.outro_bars.iter_mut().filter(|x| x.start_ms >= 217_000) {
            (bar.level_db, bar.low_db, bar.pulse) = (-10.0, -20.0, 0.1);
        }
        for s in [dj(), AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() }] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            let heard_to = locked_to(&p);
            assert!(!p.kind.beat_matched() || heard_to <= 222_200.0, "beat-matched to {heard_to:.0}: {}", p.reason);
        }
    }

    /// Tempos too far apart to stretch one to the other are met halfway, the outgoing song gliding alone first: the mix
    /// after the glide is held to the beats as well, not let through unchecked.
    #[test]
    fn a_glide_to_meet_is_held_to_the_beats() {
        let at = |from: f64, to: f64, beat: f64, sure: usize| -> Vec<crate::types::Beat> {
            (0..).map(|k| (k, from + k as f64 * beat)).take_while(|(_, t)| *t <= to).map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: k % sure == 0 }).collect()
        };
        let a = TrackAnalysis { outro_beats: at(178_200.0, 238_000.0, 600.0, 1), ..track(100.0) };
        let b = TrackAnalysis { intro_beats: at(120.0, 60_000.0, 500.0 * 1.007, 8), ..track(120.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        if p.kind.beat_matched() {
            let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
            let worst = b.intro_beats.iter().filter_map(|y| {
                let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
                (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
            }).fold(0.0, f64::max);
            assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
        }
    }

    /// An opening with no beat for its first 22 s (one stray beat at its start), its beats after that half a beat off
    /// its grid: a mix landing before them is held to them where the two songs' beats meet, not let through because
    /// its landing had none to pair.
    #[test]
    fn a_late_beat_is_still_held() {
        let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |_| 0.0), ..track(120.0) };
        let mut late = beats_at(22_000.0, 60_000.0, |_| 250.0);
        late.insert(0, crate::types::Beat { at_ms: 140, downbeat: true, sure: false });
        let quiet = BarProfile { level_db: -20.0, low_db: -30.0, pulse: 0.1, voice: 0.0, ..Default::default() };
        let bars = |i: usize| if i < 11 { quiet } else { band(i) };
        let b = TrackAnalysis { intro_beats: late, ..profiled(track(120.0), bars) };
        let a = TrackAnalysis { outro_bars: profiled(track(120.0), band).outro_bars, ..a };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        if p.kind.beat_matched() {
            let last = p.wall_of_out_song((a.outro_beats[a.outro_beats.len() - 1].at_ms - p.out_start_ms) as f64);
            let worst = b.intro_beats.iter().skip(1).filter_map(|y| {
                let at = p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64);
                (p.in_heard_ms() as f64..p.duration_ms.min(last as i64) as f64).contains(&at).then(|| a.outro_beats.iter().map(|x| (p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min))
            }).fold(0.0, f64::max);
            assert!(worst <= 25.0, "beats {worst:.0} ms apart: {}", p.reason);
        }
    }

    /// A band pushing and pulling 35 ms around its tempo every six bars (its tempo swinging 1.8 % either way, faster than
    /// one song may change speed to follow) into a steady song: both go onto one beat clock, each taking half the
    /// swing, so every pair of beats meets within 20 ms and the incoming song swings well under the band's own swing.
    #[test]
    fn a_wobbling_band_and_the_next_song_share_one_clock() {
        let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, |k| 35.0 * (std::f64::consts::TAU * k as f64 / 24.0).sin()), ..track(120.0) };
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.reason.contains("both on one beat clock") && !p.out_rates.is_empty(), "{}", p.reason);
        let mut paired = 0;
        for x in &a.outro_beats {
            let at = p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64);
            if !(0.0..=p.duration_ms as f64).contains(&at) {
                continue;
            }
            let partner = b.intro_beats.iter().map(|y| (p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64) - at).abs()).fold(f64::MAX, f64::min);
            assert!(partner <= 20.0, "the beat at {} ms is {partner:.1} ms from its partner", x.at_ms);
            paired += 1;
        }
        assert!(paired >= 16, "{paired} beats in the mix");
        let swing = p.in_rates.iter().filter(|r| r.at_ms <= p.duration_ms as f64).map(|r| (r.speed / p.tempo_ratio - 1.0).abs()).fold(0.0, f64::max);
        let band = 35.0 * std::f64::consts::TAU / 24.0 / 500.0;
        assert!(swing <= 0.7 * band, "the incoming song swings {:.2} %, the band {:.2} %", swing * 100.0, band * 100.0);
    }

    /// Beats that are all as far from the grid laid over them, or drift from it by less than a lock allows: the hits fall
    /// together all the same.
    #[test]
    fn the_hits_of_both_songs_fall_together() {
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        for late in [&|_: i64| 14.0f64, &|_| -14.0, &|k| 16.0 * (std::f64::consts::TAU * k as f64 / 90.0).sin()] as [&dyn Fn(i64) -> f64; 3] {
            let a = TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, late), ..track(120.0) };
            for s in [dj(), AutoMixSettings::default()] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                assert!(p.kind.beat_matched(), "{}", p.reason);
                let news: Vec<f64> = b.intro_beats.iter().map(|y| p.wall_of_in_song((y.at_ms - p.in_start_ms) as f64)).collect();
                let apart: Vec<f64> = a.outro_beats.iter().map(|x| p.wall_of_out_song((x.at_ms - p.out_start_ms) as f64))
                    .filter(|t| (p.in_heard_ms() as f64 + 500.0..p.out_fade_end_ms as f64).contains(t))
                    .map(|t| news.iter().map(|n| (n - t).abs()).fold(f64::MAX, f64::min))
                    .collect();
                let mean = apart.iter().sum::<f64>() / apart.len() as f64;
                assert!(apart.len() >= 8 && mean < 6.0, "{mean:.1} ms apart: {apart:.0?} {p:?}");
            }
        }
    }

    /// An ending whose band drifts too far for one grid (its own refused) but slowly, beat to beat, is still mixed:
    /// gridded by its beats and locked to them one by one; a sloppier one, its beats swinging back and forth within
    /// bars, is not beat-matched.
    #[test]
    fn a_drifting_ending_is_mixed_on_its_beats() {
        let drifting = |amp: f64, cycle: f64| TrackAnalysis {
            outro_stability: 0.2,
            outro_beats: beats_at(178_000.0, 238_000.0, |k| amp * (std::f64::consts::TAU * k as f64 / cycle).sin()),
            ..track(120.0)
        };
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let p = plan(Some(&drifting(60.0, 60.0)), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.reason.contains("locked beat by beat"), "{}", p.reason);
        let p = plan(Some(&drifting(120.0, 12.0)), Some(&b), 240_000, 240_000, &dj());
        assert_ne!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
    }

    /// A mix that has to let the outgoing song go before its music ends (here its grid stops 10 s early) plays its
    /// ending out under the next song in DJ, at the tail's level and drawn down to nothing where it turns quiet, or
    /// as far as the longest tail or mix allows. The short blend leaves it.
    #[test]
    fn the_ending_plays_out_under_the_next_song() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let to = 228_000;
        let a = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..track(128.0) };
        let b = track(128.0);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        let tail = p.out_tail.expect(&p.reason);
        assert_eq!(tail.db, TAIL_DB, "{}", p.reason);
        let (locked, heard) = (locked_to(&p), p.out_start_ms as f64 + p.out_song_ms(tail.end_ms as f64));
        assert!(locked <= to as f64 + 250.0, "{p:?}");
        let longest = p.out_start_ms as f64 + dj().max_transition_s as f64 * 1000.0;
        let want = (a.mixramp_end_ms as f64).min(locked + TAIL_MAX_MS as f64).min(longest);
        assert!((heard - want).abs() <= 5.0, "heard to {heard:.0}, not {want:.0}: {p:?}");
        let smooth = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() };
        assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &smooth).out_tail, None);
    }

    /// A beat-matched mix plays where both ends' beats were measured: an ending whose beats stop well before the song
    /// does (as the model's window stops at a closing breakdown) is not beat-matched past them on a grid carried on
    /// beyond them, which drifted 70 to 140 ms off on real songs; measured to its end, it is.
    #[test]
    fn beat_matched_mixes_stay_inside_the_measured_beats() {
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let measured = |to: f64| TrackAnalysis { outro_beats: beats_at(to - 60_000.0, to, |_| 0.0), stability: 0.8, outro_stability: 0.8, ..track(120.0) };
        let p = plan(Some(&measured(238_000.0)), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        let short = measured(200_000.0);
        let p = plan(Some(&short), Some(&b), 240_000, 240_000, &dj());
        let heard_to = locked_to(&p);
        assert!(!p.kind.beat_matched() || heard_to <= 200_000.0 + 250.0, "beat-matched to {heard_to:.0} past beats measured to 200000: {}", p.reason);
        // A machine counts on.
        let p = plan(Some(&TrackAnalysis { stability: 0.95, outro_stability: 0.95, ..short }), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && locked_to(&p) > 220_000.0, "{}", p.reason);
        // Its tracker losing the beat in the last bar, beats coming early then anywhere: the mix stays within a beat of
        // the last steady one, not the bar a song's last beat may fall short of its end by.
        let lost = |k: i64| [0.0, -160.0, -290.0, 330.0, 670.0][(k - 472).clamp(0, 4) as usize];
        let p = plan(Some(&TrackAnalysis { outro_beats: beats_at(178_000.0, 238_000.0, lost), ..track(120.0) }), Some(&b), 240_000, 240_000, &dj());
        let heard_to = locked_to(&p);
        assert!(!p.kind.beat_matched() || heard_to <= 236_120.0 + 500.0, "beat-matched to {heard_to:.0} over beats lost from 236120: {}", p.reason);
    }

    /// An ending whose beats were measured until 220 s and which then fades out: a beat-matched mix carries the grid
    /// on into the fade, as the band plays on in time, quieter; the same unmeasured bars at full level are not mixed
    /// over.
    #[test]
    fn a_fade_out_keeps_its_grid() {
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let ending = |fades: bool| {
            let mut a = profiled(TrackAnalysis { outro_beats: beats_at(178_000.0, 220_000.0, |_| 0.0), outro_grid_from_ms: 178_000, outro_grid_to_ms: 220_000, stability: 0.8, outro_stability: 0.8, ..track(120.0) }, band);
            for x in a.outro_bars.iter_mut().filter(|x| fades && x.start_ms >= 220_000) {
                x.level_db = -2.0 * ((x.start_ms - 220_000) / 2_000 + 1) as f32;
            }
            a
        };
        let heard_to = |p: &TransitionPlan| p.out_start_ms as f64 + p.out_song_ms(p.duration_ms as f64);
        let p = plan(Some(&ending(true)), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && heard_to(&p) > 221_000.0, "into the fade: {}", p.reason);
        let p = plan(Some(&ending(false)), Some(&b), 240_000, 240_000, &dj());
        assert!(!p.kind.beat_matched() || locked_to(&p) <= 222_000.0, "over bars not measured: {}", p.reason);
    }

    #[test]
    fn half_and_double_time_attacks_can_confirm_the_same_four_beat_bars() {
        for step in [250, 1_000] {
            let hits = (0..60_000 / step).map(|i| crate::types::Beat {
                at_ms: 120 + i * step, sure: true, downbeat: (i * step) % 2_000 == 0,
            }).collect::<Vec<_>>();
            let mut song = TrackAnalysis {
                intro_grid_source: crate::automix::beats::GRID_CHECKED,
                outro_grid_source: crate::automix::beats::GRID_CHECKED,
                intro_beats: hits.clone(), outro_beats: hits, ..track(120.)
            };
            assert_eq!(at_start(&song).1, Gridded::Measured);
            assert_eq!(at_end(&song).1, Gridded::Measured);
            for b in &mut song.intro_beats { b.at_ms += 250; }
            assert_eq!(at_start(&song).1, Gridded::Beats, "the bar lines disagree");
        }
    }

    /// The beat model counts an ending's beats three against two of the measured grid: its beats are mixed on, not the
    /// grid; unsure of them, the end is not gridded at all. Counted twice as fast, either grid will do. Beats wandering
    /// off one tempo count nothing.
    #[test]
    fn the_beat_models_level_wins() {
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let model = |bpm: f64, beats| TrackAnalysis { outro_bpm: bpm, outro_beats: beats, outro_grid_source: crate::automix::beats::GRID_CHECKED, ..track(120.0) };
        let steady = beats_at(178_000.0, 238_000.0, |_| 0.0);
        let (end, by, _) = at_end(&model(80.0, steady.clone()));
        assert!((end.bpm - 120.0).abs() < 0.5 && by == Gridded::Beats, "{} {by:?}", end.bpm);
        let p = plan(Some(&model(80.0, steady.clone())), Some(&b), 240_000, 240_000, &dj());
        assert_eq!((p.kind, p.tempo_ratio), (TransitionKind::BeatMatched, 1.0), "{}", p.reason);
        // Loose, and most hits without an attack: no curve holds.
        let loose: Vec<_> = steady.iter().enumerate().map(|(i, x)| crate::types::Beat { at_ms: x.at_ms + [0, 40, -40][i % 3], sure: i % 3 == 0, ..*x }).collect();
        assert!(!grid_ok(&at_end(&model(80.0, loose.clone())).0));
        let (end, by, _) = at_end(&model(240.0, loose));
        assert!((end.bpm - 240.0).abs() < 0.5 && by == Gridded::Measured && grid_ok(&end), "{} {by:?}", end.bpm);
        // An opening whose first beats run in a double-time burst before the beat settles (as Plug In Baby's remix
        // does) reads three against two over its first bars, but its beats wander off one tempo there: they count no
        // level, and its confident grid stays.
        let burst = [1_810.0, 2_010.0, 2_220.0, 2_420.0, 2_680.0, 2_880.0, 3_120.0, 3_310.0, 3_560.0, 3_770.0, 3_980.0, 4_160.0, 4_440.0, 4_640.0, 4_900.0];
        let burst: Vec<f64> = [60.0, 1_500.0].into_iter().chain(burst.map(|t| 1_500.0 + (t - 1_500.0) * 1.04)).collect();
        let settled = burst[burst.len() - 1];
        let opening: Vec<_> = burst.into_iter().chain((1..120).map(|k| settled + k as f64 * 441.4)).enumerate()
            .map(|(k, t)| crate::types::Beat { at_ms: t as i64, downbeat: k % 4 == 0, sure: true })
            .collect();
        let remix = TrackAnalysis { intro_beats: opening, intro_grid_source: crate::automix::beats::GRID_CHECKED, ..track(135.9) };
        let (start, by) = at_start(&remix);
        assert!((start.bpm - 135.9).abs() < 0.5 && by == Gridded::Measured && grid_ok(&start), "{} {by:?}", start.bpm);
    }

    /// An ending that slows over its last bars is left before it slows: two grooves locked together would part there.
    #[test]
    fn a_slowing_ending_is_left_before_it_slows() {
        let slowing = |k: i64| if k <= 460 { 0.0 } else { (1..=(k - 460)).map(|j| 500.0 * 0.015 * j as f64).sum::<f64>() };
        let mut beats = beats_at(178_000.0, 260_000.0, slowing);
        beats.retain(|x| x.at_ms <= 238_000);
        let slows = 120 + 460 * 500;
        let a = TrackAnalysis { outro_beats: beats, ..track(120.0) };
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            assert!(p.out_start_ms + p.duration_ms <= slows + 250, "{:?}: ends at {} after it slows at {slows}: {}", s.style, p.out_start_ms + p.duration_ms, p.reason);
        }
    }

    /// Where one end has no beat a blend runs long at any tempo, the beatless side carrying it, in both styles.
    #[test]
    fn beatless_ends_blend_at_any_tempo() {
        let pads = |i: usize| if i >= 24 { BarProfile { level_db: -8.0, low_db: -30.0, pulse: 0.1, voice: 0.0, ..Default::default() } } else { band(i) };
        let a = profiled(track(128.0), pads);
        let b = track(170.0);
        for style in [MixStyle::ShortBlend, MixStyle::Dj] {
            let s = AutoMixSettings { max_transition_s: style.longest_s() as f32, style, ..Default::default() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(style == MixStyle::Dj || p.kind == TransitionKind::BeatlessBlend, "{style:?}: {}", p.reason);
            assert!(p.out_start_ms + p.in_delay_ms >= a.outro_bars[24].start_ms - 60 && p.out_fade_end_ms - p.in_delay_ms >= 4_000 && p.tempo_ratio == 1.0, "over the pads: {p:?}");
            check_skip(&p, &a, &b, 240_000);
        }
    }

    /// A beatless opening (a free-time piano, say) under the outgoing song's last line sounds off its beat: no blend
    /// lays it under a voice still singing past the first quarter.
    #[test]
    fn a_beatless_opening_waits_for_the_voice() {
        let piano = |i: usize| if i < 8 { BarProfile { level_db: -6.0, low_db: -20.0, pulse: 0.1, ..band(i) } } else { band(i) };
        let b = profiled(track(170.0), piano);
        let (sung, _) = sung_until(0.5);
        assert!(moves::beatless_blend(&unmatched(&sung, &b, &dj_apart())).is_none());
        let unsung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 200_000, ..track(128.0) };
        assert!(moves::beatless_blend(&unmatched(&unsung, &b, &dj_apart())).is_some());
    }

    /// A DJ fade between kicks that are not beat-matched (out of a song sung to its end, which no handover leaves)
    /// hands the bass over once, where the fades cross; the short blend's fades keep both, and their level.
    #[test]
    fn dj_fades_hand_the_bass_over_where_they_cross() {
        let a = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(128.0) };
        let b = TrackAnalysis { bpm_confidence: 0.2, intro_bpm_confidence: 0.2, ..track(97.0) };
        let mut p = shape_fade(one_grid(Some(&a), Some(&b), FOUR_MINUTES, &dj(), false, "").expect("one of them has a beat"), Some(&a), Some(&b), &dj(), false, dj().max_transition_s as i64 * 1000);
        finish_move(&mut p, Some(&a), Some(&b), FOUR_MINUTES, &dj());
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        let swap = p.bass_swap.expect(&p.reason);
        let cross = (p.in_fade_start_ms.max(p.out_fade_start_ms) + p.in_fade_end_ms.min(p.out_fade_end_ms)) / 2;
        assert!(swap.at_ms < cross && cross < swap.at_ms + swap.len_ms && swap.len_ms <= 1_000, "{p:?}");
        assert!(p.mid_dip.is_none() && p.low_pass.is_none(), "one voice, timbres alike: nothing dipped or swept: {p:?}");
        let smooth = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert!(smooth.kind == TransitionKind::MixRampFade && smooth.bass_swap.is_none(), "{}", smooth.reason);
    }

    #[test]
    fn mixramp_overlaps_the_quiet_ends() {
        let s = AutoMixSettings { max_transition_s: 12.0, match_loudness: true, ..Default::default() };
        let a = TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, silence_end_ms: 230_000, mixramp_end_ms: 226_000, lufs: -8.0, ..track(128.0) };
        let b = TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, silence_start_ms: 1_000, mixramp_start_ms: 3_000, lufs: -14.0, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::MixRampFade);
        assert_eq!((p.out_start_ms, p.in_start_ms, p.duration_ms), (224_000, 1_000, 6_000));
        assert_eq!(p.in_fade_end_ms, 2_000, "the incoming fade follows its own ramp");
        assert!(p.low_pass.is_none(), "same key: no low-pass: {p:?}");
        assert_eq!(p.in_gain_db, 6.0, "incoming 6 dB quieter gets 6 dB");
        check_skip(&p, &a, &b, 240_000);

        // An abrupt end into a loud start still shares the last five seconds, the two crossing over all of it:
        // a loud start comes in at once only over a quiet tail.
        let a = TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, silence_end_ms: 240_000, mixramp_end_ms: 240_000, ..track(128.0) };
        let b = TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, silence_start_ms: 0, mixramp_start_ms: 0, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert_eq!((p.duration_ms, p.in_fade_end_ms, p.out_start_ms), (MIN_MIXRAMP_MS, MIN_MIXRAMP_MS, 240_000 - MIN_MIXRAMP_MS));
        let quiet_tail = TrackAnalysis { mixramp_end_ms: 234_000, ..a.clone() };
        let p = plan(Some(&quiet_tail), Some(&b), 240_000, 240_000, &s);
        assert_eq!(p.in_fade_end_ms, MIN_FADE_MS, "over a quiet tail a loud start comes in at once");

        let p = plan(Some(&a), None, 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::MixRampFade);
        assert_eq!(p.duration_ms, MIN_MIXRAMP_MS);
        assert_eq!(p.in_start_ms, 0);
    }

    #[test]
    fn silence_not_mixed_over() {
        // 40 s of trailing silence and a 25 s silent lead-in are skipped whole.
        let a = TrackAnalysis { silence_end_ms: 200_000, mixramp_end_ms: 198_000, outro_start_ms: 170_000, ..track(128.0) };
        let b = TrackAnalysis {
            silence_start_ms: 25_000,
            mixramp_start_ms: 26_000,
            beat_offset_ms: 25_020.0 % (60_000.0 / 128.0),
            intro_beat_offset_ms: 25_020.0 % (60_000.0 / 128.0),
            intro_end_ms: 25_020 + 15_000,
            ..track(128.0)
        };
        for s in [AutoMixSettings::default(), AutoMixSettings { beat_match: false, ..Default::default() }] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            check_skip(&p, &a, &b, 240_000);
            let swap = if p.bass_swap.is_some() { swap_at(&p) } else { p.duration_ms / 2 };
            assert!(p.out_start_ms + swap <= 200_000 + 500, "{}: {p:?}", p.reason);
            assert!(p.in_start_ms >= 25_000 - 500, "{}: {p:?}", p.reason);
        }
    }

    #[test]
    fn leaves_before_its_end() {
        // A six-bar coda: the swap lands where it begins.
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let exit = (120.0 + bar * (((238_500.0 - 120.0) / bar).floor() - 6.0)) as i64;
        let a = TrackAnalysis { exit_ms: exit, ..track(128.0) };
        let b = track(128.0);
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(((p.out_start_ms + swap_at(&p)) - exit).abs() <= 2, "{}: swap at {}", p.reason, p.out_start_ms + swap_at(&p));
        assert!(p.reason.contains("closing breakdown"), "{}", p.reason);
        assert!((lands(&p, b.intro_end_ms) - swap_at(&p) as f64).abs() <= 2.0, "{}", p.reason);
        check_skip(&p, &a, &b, 240_000);
        // A coda too long to skip is played.
        let exit = (120.0 + bar * (((238_500.0 - 120.0) / bar).floor() - 14.0)) as i64;
        let a = TrackAnalysis { exit_ms: exit, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        check_skip(&p, &a, &b, 240_000);
        assert!(p.out_start_ms + swap_at(&p) > exit, "{}", p.reason);

        // Leaves before short hidden track.
        // Song ends at 180 s, 40 s of silence, a 10 s hidden track: mixed at 180 s.
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let end = (120.0 + bar * 96.0) as i64; // a downbeat, 180 s
        let a = TrackAnalysis {
            exit_ms: end,
            gap_ms: end,
            gap_end_ms: end + 40_000,
            silence_end_ms: end + 50_000,
            mixramp_end_ms: end + 49_000,
            outro_start_ms: end - (16.0 * bar) as i64,
            ..track(128.0)
        };
        let b = track(128.0);
        for s in [AutoMixSettings::default(), AutoMixSettings { beat_match: false, ..Default::default() }] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            check_skip(&p, &a, &b, 240_000);
            assert!(p.out_start_ms + p.duration_ms <= end + 2_000, "{}: {p:?}", p.reason);
        }
        // 30 s of hidden music is over the cap: played.
        let a = TrackAnalysis { exit_ms: 0, silence_end_ms: end + 70_000, mixramp_end_ms: end + 69_000, ..a };
        let p = plan(Some(&a), Some(&b), 260_000, 240_000, &AutoMixSettings::default());
        check_skip(&p, &a, &b, 260_000);
        assert!(p.out_start_ms > end + 40_000, "{}: {p:?}", p.reason);
    }

    #[test]
    fn far_keys_mix_quick() {
        let a = track(128.0);
        let b = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
        let bar = 4.0 * 60_000.0 / 128.0;
        // Without a pitch-keeping stretch to match the keys (varispeed), both styles: a quick beat-matched mix, never a
        // cut.
        let with = |style| AutoMixSettings { max_transition_s: 40.0, style, keep_pitch: false, ..Default::default() };
        for (style, most) in [(MixStyle::ShortBlend, 5.25), (MixStyle::Dj, 17.25)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &with(style));
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{style:?}: {}", p.reason);
            assert!(p.duration_ms as f64 <= most * bar + 1.0 && p.reason.contains("keys far apart"), "{style:?}: {}", p.reason);
            check_skip(&p, &a, &b, 240_000);
        }
        // No mix fits (tempos too far apart): the short blend's melt, or a DJ's switch.
        let b = TrackAnalysis { bpm: 150.0, intro_bpm: 150.0, ..b };
        for (style, kind) in [(MixStyle::ShortBlend, TransitionKind::FilterRide), (MixStyle::Dj, TransitionKind::ReverbWash)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &with(style));
            assert_eq!(p.kind, kind, "{style:?}: {}", p.reason);
        }
    }

    #[test]
    fn dj_fades_the_outgoing_song_over_a_bar_at_least() {
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        // Leaving on a closing breakdown four bars from the end.
        let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
        let a = TrackAnalysis { exit_ms: (end - 4.0 * bar) as i64, ..track(128.0) };
        // A drop 16 bars in, the run-up from the first bar: the whole length cap of a short mix (a timbre gap).
        let drop = (120.0 + 16.0 * bar) as i64;
        let dark = TrackAnalysis { outro_centroid: 500.0, ..a.clone() };
        let b = TrackAnalysis { drop_ms: drop, intro_end_ms: drop, ..track(128.0) };
        // And its unsung last bars looped under the run-up: a loop has no end of its own.
        let looped = profiled(sung_until(9.0).0, band);
        for a in [&a, &dark, &looped] {
            let p = plan(Some(a), Some(&b), 240_000, 240_000, &dj());
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "the outgoing song stops within a bar: {p:?}");
            check_skip(&p, a, &b, 240_000);
        }
    }

    #[test]
    fn dj_brings_the_incoming_instruments_in_before_its_voice() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let a = track(128.0);
        // Sixteen instrumental bars, then the voice; the drop eight bars after that.
        let voice = (120.0 + 16.0 * bar) as i64;
        let b = TrackAnalysis { vocal_start_ms: voice, vocal_end_ms: 200_000, drop_ms: (120.0 + 24.0 * bar) as i64, ..track(128.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.in_start_ms < voice, "it comes in singing: {}", p.reason);
        assert!(lands(&p, voice) >= swap_at(&p) as f64 - 1.0, "its voice comes in under the run-up: {}", p.reason);
        // Sung from its first bar, it comes in all the same.
        let cold = TrackAnalysis { vocal_start_ms: 120, ..b.clone() };
        assert_eq!(plan(Some(&a), Some(&cold), 240_000, 240_000, &dj()).kind, TransitionKind::BeatMatched);
    }

    #[test]
    fn dj_mixes_far_keys_on_the_incoming_instruments() {
        let a = track(128.0);
        // Keys far apart that varispeed cannot match, the voice from the end of the intro: a quick mix, in before the
        // voice.
        let b = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
        let sung = TrackAnalysis { vocal_start_ms: b.intro_end_ms, vocal_end_ms: 200_000, ..b };
        let p = plan(Some(&a), Some(&sung), 240_000, 240_000, &AutoMixSettings { keep_pitch: false, ..dj() });
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.in_start_ms < sung.vocal_start_ms, "it comes in singing: {}", p.reason);
        assert!(lands(&p, sung.vocal_start_ms) >= swap_at(&p) as f64 - 1.0, "its voice comes in under the run-up: {}", p.reason);
        check_skip(&p, &a, &sung, 240_000);
    }

    #[test]
    fn beat_matched_mixes_bring_the_incoming_song_in_over_a_bar() {
        let bar = 4.0 * 60_000.0 / 128.0;
        // Every singing layout of the two ends: the outgoing voice ending 0 to 8 bars from the end, the incoming one
        // starting 0 to 16 bars in.
        for out_bars in 0..=8 {
            let (a, _) = sung_until(out_bars as f64);
            for in_bars in [0, 1, 2, 4, 8, 16] {
                let b = TrackAnalysis { vocal_start_ms: (120.0 + in_bars as f64 * bar) as i64, vocal_end_ms: 200_000, ..track(128.0) };
                for s in [dj(), AutoMixSettings { max_transition_s: 40.0, ..Default::default() }] {
                    let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                    if p.kind == TransitionKind::BeatMatched {
                        let rise = (p.in_fade_end_ms - p.in_fade_start_ms) as f64;
                        assert!(rise >= bar - 1.0, "{:?}, sung to {out_bars} bars from the end, from bar {in_bars}: in over {rise} ms: {}", s.style, p.reason);
                    }
                }
            }
        }
    }

    #[test]
    fn a_singer_can_finish_the_line_after_the_band_fades() {
        // The drums leave at 224 s and the mix drops at 231 s. The last
        // syllables straddle two bars, each with less than a beat of voice.
        let mut a = TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 237_000, exit_ms: 224_000, mixramp_end_ms: 231_000,
            outro_bars: [232_000, 234_000, 236_000].map(|start_ms| BarProfile {
                start_ms, voice: 0.18, level_db: -16.0, ..Default::default()
            }).to_vec(),
            ..track(120.0)
        };
        let settings = AutoMixSettings { max_transition_s: 6.0, ..Default::default() };
        for grid in [true, false] {
            if !grid {
                a.bpm_confidence = 0.0;
                a.outro_bpm_confidence = 0.0;
            }
            let p = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
            assert!(p.out_start_ms + p.out_fade_start_ms >= a.vocal_end_ms, "{p:?}");
            assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.silence_end_ms as f64, "{p:?}");
            assert!(p.duration_ms <= 6_000, "{p:?}");
        }
        a.outro_bars.iter_mut().for_each(|b| b.voice = 0.0);
        let ring = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
        assert!(ring.out_start_ms + ring.duration_ms <= a.mixramp_end_ms, "{ring:?}");
        // An earlier drum exit would skip more than the allowed 15 seconds.
        a.exit_ms = 222_000;
        let long = plan(Some(&a), None, a.duration_ms, 240_000, &settings);
        assert!(long.out_start_ms + long.duration_ms >= a.silence_end_ms - MAX_SKIP_MS, "{long:?}");
    }

    #[test]
    fn a_release_in_the_reverb_still_holds_the_audible_line() {
        let a = TrackAnalysis {
            vocal_start_ms: 10_000, vocal_end_ms: 238_500,
            outro_bars: vec![crate::types::BarProfile { start_ms: 234_000, voice: 0.9, ..Default::default() }],
            ..track(120.0)
        };
        // The aligned fade would finish at 234 s. The last line is still
        // audible to 236 s. There is no full bar after its estimated end.
        let fade = |max_len| {
            let mut p = blank(TransitionKind::MixRampFade, 228_000, 0, 6_000, String::new());
            hold_through_line(&mut p, Some(&a), None, &AutoMixSettings::default(), max_len, a.vocal_end_ms);
            p
        };
        let p = fade(12_000);
        assert_eq!(p.out_start_ms + p.out_fade_start_ms, a.mixramp_end_ms);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.mixramp_end_ms + MIN_FADE_MS);
        assert!(p.out_start_ms + p.duration_ms <= a.silence_end_ms);
        let capped = fade(6_500);
        assert_eq!(capped.duration_ms, 6_500);
        assert!(capped.out_fade_end_ms <= capped.duration_ms);
    }

    #[test]
    fn dj_hands_over_after_the_last_line() {
        // A closing breakdown of seven bars, the voice running a bar into it; the next song without a grid, so a
        // handover on the outgoing downbeats: in the breakdown after the line, not over the line.
        let bar: f64 = 4.0 * 60_000.0 / 128.0;
        let end = 120.0 + bar * ((238_500.0 - 120.0) / bar).floor();
        let exit = (end - 7.0 * bar) as i64;
        let vocal_end = (end - 6.0 * bar) as i64;
        let a = TrackAnalysis { exit_ms: exit, vocal_start_ms: 10_000, vocal_end_ms: vocal_end, ..track(128.0) };
        let b = TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..track(128.0) };
        for s in [dj(), after(TransitionKind::FilterRide)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(matches!(p.kind, TransitionKind::ReverbWash | TransitionKind::EchoOut), "{}", p.reason);
            let from = p.out_start_ms + p.out_fade_start_ms;
            assert!(from >= vocal_end - 1, "{:?} over the singing: {}", p.kind, p.reason);
            check_skip(&p, &a, &b, 240_000);
        }
    }

    /// A fade out of a song singing near its end holds it whole until the line ends, lengthened for it within the
    /// longest mix, the incoming voice band cut until then, and falls over a bar at least. A DJ lets the line finish too;
    /// The short blend may glow out after it.
    #[test]
    fn fades_hold_through_the_last_line() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let (a, vocal_end) = sung_until(1.5);
        let gridless = |t: TrackAnalysis| TrackAnalysis { bpm_confidence: 0.1, intro_bpm_confidence: 0.1, outro_bpm_confidence: 0.1, ..t };
        // Tempos too far apart to mix, no grid on the incoming song, or none on either.
        let slow = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, ..track(95.0) };
        let pairs = [(a.clone(), slow), (a.clone(), gridless(track(128.0))), (gridless(a), gridless(track(128.0)))];
        for (a, b) in &pairs {
            let p = plan(Some(a), Some(b), 240_000, 240_000, &dj_apart());
            assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end - 1 && p.out_start_ms + p.out_fade_end_ms <= 240_000, "{p:?}");
            let p = plan(Some(a), Some(b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
            if p.kind == TransitionKind::ReverbWash {
                assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end, "glows out over the singing: {}", p.reason);
                continue;
            }
            assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
            let held_to = vocal_end - p.out_start_ms;
            assert!(p.out_fade_start_ms >= held_to - 1, "falls at {} of {held_to}: {}", p.out_fade_start_ms, p.reason);
            assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "{p:?}");
            assert!(p.vocal_duck.is_some_and(|d| d.until_ms >= p.out_fade_start_ms), "{p:?}");
            check_skip(&p, a, b, 240_000);
        }
    }

    #[test]
    fn a_short_fade_can_leave_the_grid_to_finish_a_timed_line() {
        check_last_word(0);
    }

    #[test]
    fn a_timed_word_can_end_in_the_first_quiet_block() {
        check_last_word(60);
    }

    fn check_last_word(past_trim: i64) {
        let mut a = TrackAnalysis { mixramp_end_ms: 238_300, ..track(180.0) };
        let last = a.silence_end_ms + past_trim;
        a.apply_vocals(crate::automix::VocalPhrases::Timed(vec![
            crate::types::VocalSpan { start_ms: 10_000, end_ms: 12_000 },
            crate::types::VocalSpan { start_ms: last - 1_800, end_ms: last },
        ]));
        let b = track(126.0);
        for style in [MixStyle::ShortBlend, MixStyle::Dj] {
            let s = AutoMixSettings { style, filter_effects: false, max_transition_s: 6.0, ..Default::default() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.out_start_ms + p.out_fade_end_ms >= last, "{style:?}: {p:?}");
            assert!(p.duration_ms <= 6_000);

            // A cached analysis can run a little longer than the stream being played.
            let shorter = last - 1_500;
            let p = plan(Some(&a), Some(&b), shorter, 240_000, &s);
            assert_eq!(p.out_start_ms + p.out_fade_end_ms, shorter, "{style:?}: {p:?}");
        }
    }

    /// A line sung on past where a plain fade would end (the song turning quiet under it) holds the fade until it is
    /// sung, the fade lengthened for it, then falls over a bar.
    #[test]
    fn a_fade_waits_for_a_line_sung_past_it() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let (a, vocal_end) = sung_until(2.0);
        let a = TrackAnalysis { mixramp_end_ms: vocal_end - (2.0 * bar) as i64, ..a };
        let b = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, ..track(95.0) };
        for style in [MixStyle::ShortBlend, MixStyle::Dj] {
            let s = AutoMixSettings { style, filter_effects: false, max_transition_s: 30.0, max_tempo_change_pct: 0.999 * style.tempo_pct(), ..Default::default() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::MixRampFade, "{style:?}: {}", p.reason);
            assert!(p.out_start_ms + p.out_fade_start_ms >= vocal_end - 1, "{style:?} falls over the line: {p:?}");
            assert!((p.out_fade_end_ms - p.out_fade_start_ms) as f64 >= bar - 1.0, "{style:?}: {p:?}");
            check_skip(&p, &a, &b, 240_000);
        }
    }

    /// A fade between clashing keys darkens the outgoing song. Held through a line sung past the fade, it darkens over
    /// its fall: the sweep still runs forward.
    #[test]
    fn a_held_fade_darkens_as_it_falls() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let (a, vocal_end) = sung_until(2.0);
        let a = TrackAnalysis { mixramp_end_ms: vocal_end - (2.0 * bar) as i64, ..a };
        let b = TrackAnalysis { bpm: 95.0, intro_bpm: 95.0, key: camelot(6, false), ..track(95.0) };
        let s = AutoMixSettings { max_transition_s: 30.0, max_tempo_change_pct: 0.999 * MixStyle::ShortBlend.tempo_pct(), ..Default::default() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        let lp = p.low_pass.expect(&p.reason);
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        assert!(lp.start_ms >= p.out_fade_start_ms && lp.end_ms > lp.start_ms, "{p:?}");
        assert_eq!(lp.end_ms, p.out_fade_end_ms, "dark once it is gone: {p:?}");
    }

    /// A song that stops cold, its last hit ringing out, ends on its stop: a mix that cannot blend starts the next
    /// song there under the ring-out instead of fading the bars before it. The last hit glows into a reverb from a beat
    /// before the stop, the song itself gone a bar after it, dry again right after a glow.
    #[test]
    fn a_song_that_stops_ends_on_its_stop() {
        let beat: f64 = 60_000.0 / 128.0;
        let stop = (120.0 + 500.0 * beat) as i64;
        // Its ring-out found as a closing breakdown, or its stop alone (too short a ring for a bar of it), the last
        // word ending on it; and its stop a second before its file ends, too little ring for the glow's reverb.
        let rung = TrackAnalysis { exit_ms: stop, ..track(128.0) };
        let cold = TrackAnalysis { stop_ms: stop, vocal_start_ms: 20_000, vocal_end_ms: stop + 100, ..track(128.0) };
        let end = stop + 1000;
        let clipped = TrackAnalysis { duration_ms: end, silence_end_ms: end, mixramp_end_ms: stop + 800, ..cold.clone() };
        let far_tempo = track(150.0);
        let far_keys = TrackAnalysis { key: camelot(6, false), ..far_tempo.clone() };
        let glow = beat.round() as i64;
        for (style, previous, lead) in [(MixStyle::ShortBlend, None, glow), (MixStyle::ShortBlend, Some(TransitionKind::ReverbWash), 0)] {
            let songs = [(&rung, 240_000), (&cold, 240_000), (&clipped, end)];
            for ((b, beat_match), (a, out_dur)) in [(&far_tempo, true), (&far_keys, true), (&far_tempo, false), (&far_keys, false)].into_iter().flat_map(|x| songs.map(|a| (x, a))) {
                let s = AutoMixSettings { max_transition_s: 40.0, style, beat_match, previous, ..Default::default() };
                let p = plan(Some(a), Some(b), out_dur, 240_000, &s);
                let kind = if lead > 0 { TransitionKind::ReverbWash } else { TransitionKind::MixRampFade };
                assert_eq!((p.kind, p.out_start_ms + lead, p.in_start_ms, p.in_delay_ms), (kind, stop, b.silence_start_ms, lead), "{style:?}: {p:?}");
                assert!(p.in_fade_end_ms - p.in_fade_start_ms <= MIN_FADE_MS && p.low_pass.is_none(), "the next song comes in at once: {p:?}");
                assert_eq!(p.out_fade_start_ms, lead, "the hit is heard whole: {p:?}");
                assert_eq!(p.reverb.map(|r| r.send.end_ms), (lead > 0).then_some(2 * lead), "{p:?}");
                let ring = a.silence_end_ms - stop;
                let falls = if lead > 0 { lead + (4.0 * beat).round().min(ring as f64) as i64 } else { p.duration_ms };
                assert_eq!(p.out_fade_end_ms, falls, "{p:?}");
                assert!(p.out_tail.is_none(), "the glow carries it on, the song not played out under it: {p:?}");
                // The ring-out heard to its end, the song's own or the reverb's after it; of the song nothing past it.
                let rings = p.reverb.map_or(0, |r| r.send.end_ms + (r.decay_s * 500.0) as i64);
                assert_eq!(p.duration_ms, (lead + ring).max(rings), "the ring-out is heard to its end: {p:?}");
                assert!(p.out_start_ms as f64 + p.out_held_ms() <= a.silence_end_ms as f64 + 0.5, "{p:?}");
                check_skip(&p, a, b, out_dur);
            }
        }
    }

    #[test]
    fn a_stop_fits_the_whole_send_inside_the_transition_limit() {
        let a = TrackAnalysis { stop_ms: 235_000, ..track(120.0) };
        let b = track(160.0);
        for max_transition_s in [0.3, 1.0, 4.0, 4.5, 6.0] {
            let s = AutoMixSettings { max_transition_s, ..Default::default() };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(p.duration_ms <= (max_transition_s * 1000.0) as i64, "{p:?}");
            assert_eq!(p.out_start_ms + p.in_delay_ms, a.stop_ms, "{p:?}");
            assert!(p.in_fade_end_ms <= p.duration_ms);
        }
    }

    /// Sung up to its stop, its beats held only well before it: a beat-matched mix there lets the singing go under the
    /// next song, so the song ends on its stop instead; its beats held to the end, or to a bar before it (a word or two
    /// let go), the mix is beat-matched.
    #[test]
    fn singing_cut_short_gives_way_to_the_stop() {
        let beat: f64 = 60_000.0 / 128.0;
        let bar = 4.0 * beat;
        let stop = (120.0 + 500.0 * beat) as i64;
        let held = TrackAnalysis { stop_ms: stop, vocal_start_ms: 20_000, vocal_end_ms: stop + 100, ..track(128.0) };
        let held_to = |bars: f64| TrackAnalysis { outro_grid_from_ms: stop - (40.0 * bar) as i64, outro_grid_to_ms: stop - (bars * bar) as i64, ..held.clone() };
        let (close, early) = (held_to(1.0), held_to(4.0));
        let b = track(128.0);
        for style in [MixStyle::Dj, MixStyle::ShortBlend] {
            let s = AutoMixSettings { style, max_transition_s: 40.0, max_tempo_change_pct: style.tempo_pct(), ..dj() };
            for a in [&held, &close] {
                let p = plan(Some(a), Some(&b), 240_000, 240_000, &s);
                assert!(p.kind.beat_matched(), "{style:?}: {}", p.reason);
            }
            let p = plan(Some(&early), Some(&b), 240_000, 240_000, &s);
            // A DJ makes something of its end instead.
            let on_stop = (p.kind, p.out_start_ms + beat.round() as i64) == (TransitionKind::ReverbWash, stop);
            assert_eq!(on_stop, style == MixStyle::ShortBlend, "{style:?}: {}", p.reason);
        }
    }

    /// A stop with no ring to start the next song under (a cut, shorter than a bar): a DJ lets the song finish and switches.
    /// Without effects the next one comes in on that stop rather than over a fade of its last bars.
    #[test]
    fn a_cut_stop_is_switched_off() {
        let beat: f64 = 60_000.0 / 128.0;
        let stop = (120.0 + 500.0 * beat) as i64;
        let a = TrackAnalysis { stop_ms: stop, mixramp_end_ms: stop + 300, silence_end_ms: stop + 600, ..track(128.0) };
        let b = track(150.0);
        let unlocked = AutoMixSettings { beat_match: false, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &unlocked);
        assert!(p.reason.starts_with("switch"), "{}", p.reason);
        assert!(p.out_start_ms + p.in_delay_ms >= stop, "{p:?}");
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..unlocked });
        assert_eq!((p.kind, p.out_start_ms), (TransitionKind::MixRampFade, stop), "{}", p.reason);
        assert!(p.reason.starts_with("on its stop"), "{}", p.reason);
    }

    /// A song that stops cold is never heard faintly past its stop under the next one: a fade it stops under ends on
    /// the stop, and an ending played out there at the latest, still heard up to it; the short blend's fades as well.
    #[test]
    fn a_stop_is_not_heard_under_the_next_song() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let to = 228_000;
        let free = TrackAnalysis { outro_grid_from_ms: to - (24.0 * bar) as i64, outro_grid_to_ms: to, ..track(128.0) };
        let b = track(128.0);
        let smooth = AutoMixSettings { style: MixStyle::ShortBlend, max_transition_s: 12.0, max_tempo_change_pct: MixStyle::ShortBlend.tempo_pct(), ..dj() };
        let p = plan(Some(&free), Some(&b), 240_000, 240_000, &dj());
        let song = |p: &TransitionPlan, wall: i64| p.out_start_ms as f64 + p.out_song_ms(wall as f64);
        let tail = p.out_tail.expect(&p.reason);
        let (fading, fade_end, tail_end) = (song(&p, p.out_fade_start_ms), song(&p, p.out_fade_end_ms), song(&p, tail.end_ms));
        for (stop, in_tail) in [((fading + fade_end) / 2.0, false), ((fade_end + tail_end) / 2.0, true)] {
            let a = TrackAnalysis { stop_ms: stop as i64, ..free.clone() };
            for s in [dj(), smooth.clone()] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                let at = p.wall_of_out_song(a.stop_ms as f64 - p.out_start_ms as f64);
                let silent = p.out_tail.map_or(p.out_fade_end_ms, |t| t.end_ms) as f64;
                assert!(p.out_fade_start_ms as f64 >= at - 1.0 || silent <= at + 1.0, "heard past its stop at {at:.0}: {p:?}");
                if in_tail && s.style == MixStyle::Dj {
                    assert!(p.out_tail.is_some_and(|t| (t.end_ms as f64 - at).abs() <= 1.0), "played out to its stop at {at:.0}: {p:?}");
                }
            }
        }
    }

    /// Sung to its end, into a song too far off in tempo to match: the short blend leaves off the last word, which rings into
    /// a reverb as the next song rises, or, where the file ends on the word, throws the last line in up to a bar early;
    /// after a glow the next song rises from below under the last line instead, low-passed, and has the bass before the
    /// outgoing song falls. A DJ leaves off the last word as well.
    #[test]
    fn sung_endings_glow_or_rise_off_the_last_word() {
        let beat: f64 = 60_000.0 / 128.0;
        let stop = 120.0 + 480.0 * beat;
        let ring_out = |at: f64| -> Vec<BarProfile> {
            (0..64).map(|i| {
                let start = at - 48.0 * 4.0 * beat + i as f64 * 4.0 * beat;
                BarProfile { start_ms: start as i64, level_db: if start < at { 0.0 } else { -24.0 }, low_db: 0.0, pulse: 1.0, voice: if start < at { 1.0 } else { 0.0 }, change: 0.0, ..BarProfile::default() }
            }).collect()
        };
        let to_stop = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: stop as i64, outro_bars: ring_out(stop), ..track(128.0) };
        let to_end = TrackAnalysis { vocal_start_ms: 20_000, vocal_end_ms: 239_900, silence_end_ms: 240_000, outro_bars: ring_out(240_000.0), ..track(128.0) };
        let b = track(170.0);
        for (a, cross) in [(&to_stop, stop), (&to_end, 240_000.0 - 3.0 * beat)] {
            let smooth = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
            let p = plan(Some(a), Some(&b), 240_000, 240_000, &smooth);
            assert!(p.kind == TransitionKind::ReverbWash && p.reason.contains("off its last word"), "{}", p.reason);
            let at = p.out_start_ms as f64 + p.out_fade_start_ms as f64;
            assert!((at - cross).abs() <= 1.0 && a.vocal_end_ms as f64 - at <= 4.0 * beat, "{p:?}");
            assert_eq!((p.in_fade_start_ms, p.in_fade_end_ms), (p.out_fade_start_ms, p.out_fade_end_ms), "one crossing");
            let send = p.reverb.expect(&p.reason).send;
            assert!(p.out_start_ms + send.end_ms >= a.vocal_end_ms, "{p:?}");
            assert!(send.start_ms <= p.out_fade_start_ms - (2.0 * beat) as i64 && p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0, "{p:?}");
            let r = plan(Some(a), Some(&b), 240_000, 240_000, &AutoMixSettings { previous: Some(TransitionKind::ReverbWash), ..smooth });
            assert!(r.kind == TransitionKind::FilterRide && r.reason.starts_with("rise"), "{}", r.reason);
            let off = AutoMixSettings { previous: Some(TransitionKind::ReverbWash), bass_swap: false, ..smooth };
            let plain = plan(Some(a), Some(&b), 240_000, 240_000, &off);
            assert!(plain.bass_swap.is_none() && plain.in_low_pass.is_some());
            let (lp, swap) = (r.in_low_pass.expect(&r.reason), r.bass_swap.expect(&r.reason));
            assert!(lp.from_hz <= 300.0 && lp.start_ms == 0 && lp.end_ms == r.duration_ms, "{r:?}");
            assert!(r.in_fade_end_ms <= r.out_fade_start_ms && swap.at_ms + swap.len_ms <= r.out_fade_start_ms, "{r:?}");
            assert!((r.out_start_ms as f64 + r.out_fade_start_ms as f64 - cross).abs() <= 1.0, "{r:?}");
            assert!(r.out_start_ms + r.out_fade_end_ms >= a.vocal_end_ms, "{r:?}");
            check_skip(&p, a, &b, 240_000);
            check_skip(&r, a, &b, 240_000);
            // DJ leaves at the last word too, the song's part of it inside the song.
            let d = plan(Some(a), Some(&b), 240_000, 240_000, &dj_apart());
            let left = d.out_start_ms + d.in_delay_ms;
            assert!(left as f64 >= cross - beat && d.out_start_ms + d.out_fade_end_ms <= 240_000, "{left} for {cross}: {d:?}");
            check_skip(&d, a, &b, 240_000);
        }
        // The fall ends a beat before the file does. When we know
        // the singer is still there, neither crossing can fit.
        let mut timed = to_end;
        timed.vocals.push(crate::types::VocalSpan { start_ms: 238_000, end_ms: timed.vocal_end_ms });
        let room = Room { out_dur: 240_000, in_dur: 240_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let pair = Pair { a: &timed, b: Some(&b), room, s: &AutoMixSettings::default(), why_not: "" };
        assert!(moves::afterglow(&pair).is_none());
        assert!(moves::rise(&pair).is_none());
        let p = plan(Some(&timed), Some(&b), 240_000, 240_000, pair.s);
        assert!(p.out_start_ms + p.out_fade_end_ms >= timed.vocal_end_ms, "{p:?}");
    }

    /// The bass changes hands in a sixteenth only as a DJ mix lands on a drop; elsewhere the two basses blend, over
    /// two bars in a DJ mix of one key, a bar in the short blend.
    #[test]
    fn bass_swaps_are_quick_only_into_a_drop() {
        let beat: f64 = 60_000.0 / 128.0;
        let a = track(128.0);
        let drop = TrackAnalysis { drop_ms: (120.0 + 32.0 * beat) as i64, ..track(128.0) };
        let smooth = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
        for (b, s, len) in [(&drop, dj(), beat / 4.0), (&a, dj(), beat), (&drop, smooth.clone(), 4.0 * beat), (&a, smooth, 4.0 * beat)] {
            let p = plan(Some(&a), Some(b), 240_000, 240_000, &s);
            assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
            assert_eq!(p.bass_swap.expect(&p.reason).len_ms, len.round() as i64, "{:?}: {}", s.style, p.reason);
        }
    }

    /// An echo-out repeats the outgoing song's last beat: over a sung line that is a stutter. It is never planned over
    /// a sung ending, whatever else fails.
    #[test]
    fn sung_endings_never_echo() {
        let sung = TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(128.0) };
        let far = TrackAnalysis { key: camelot(6, false), ..track(128.0) };
        for style in [MixStyle::ShortBlend, MixStyle::Dj] {
            for (out, inc) in [(sung.clone(), far.clone()), (sung.clone(), TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, ..far.clone() }), (sung.clone(), TrackAnalysis { bpm: 150.0, intro_bpm: 150.0, ..far.clone() })] {
                for filter_effects in [true, false] {
                    let s = AutoMixSettings { max_transition_s: 40.0, filter_effects, style, ..Default::default() };
                    let p = plan(Some(&out), Some(&inc), 240_000, 240_000, &s);
                    assert!(p.kind != TransitionKind::EchoOut && p.echo.is_none(), "{style:?}: {}", p.reason);
                }
            }
        }
    }

    /// Sung to its end into a song that starts singing eight bars before its drop (as Nobody's Listening into High
    /// Waters): neither style lays one voice under the other for more than a bar, though a long run-up into the drop
    /// would.
    #[test]
    fn two_voices_meet_for_a_bar_at_most() {
        let bar = 4.0 * 60_000.0 / 128.0;
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_500, ..track(128.0) });
        let drop = (120.0 + 16.0 * bar) as i64;
        let b = TrackAnalysis { drop_ms: drop, intro_end_ms: drop, vocal_start_ms: (120.0 + 8.0 * bar) as i64, vocal_end_ms: 200_000, ..track(128.0) };
        let b = sung_bars(b);
        for s in [AutoMixSettings { max_transition_s: 40.0, ..Default::default() }, dj()] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            let out_sung = (a.vocal_end_ms - p.out_start_ms).clamp(0, p.duration_ms) as f64;
            let in_sung = (((b.vocal_start_ms - p.in_start_ms) as f64 / p.tempo_ratio).max(0.0) + p.in_loop.map_or(0.0, |l| (l.ms * l.repeats as i64) as f64)).min(p.duration_ms as f64);
            // A singer held back is not one of two.
            let in_sung = in_sung.max(p.held_back.map_or(0.0, |h| h.at_ms as f64));
            assert!(out_sung - in_sung <= bar + 1.0, "{:?}: {:.0} ms of both singing: {}", s.style, out_sung - in_sung, p.reason);
            check_skip(&p, &a, &b, 240_000);
        }
    }

    /// The outgoing song gives up its highs, its bass and its place only to a next song that is loud enough to fill it.
    /// Under a quiet intro those effects left seven seconds without highs or bass, and sounded muffled.
    #[test]
    fn nothing_is_taken_that_the_next_song_does_not_put_back() {
        let edge = |level: u8| Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![60; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { tail: Some(edge(24)), lufs: -12.0, ..profiled(track(169.0), band) };
        let next = |level: u8| {
            let mut head = edge(24);
            head.levels[..120].fill(level);
            TrackAnalysis { head: Some(head), lufs: -12.0, key: camelot(5, false), ..profiled(track(168.0), band) }
        };
        let (loud, quiet) = (next(24), next(56));
        let p = plan(Some(&a), Some(&loud), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.bass_swap.is_some() && (p.low_pass.is_some() || p.high_pass.is_some()), "the effects it has otherwise: {p:?}");
        for s in [dj(), AutoMixSettings::default()] {
            let p = plan(Some(&a), Some(&quiet), 240_000, 240_000, &s);
            // Until the next song is up, 24 s into it.
            let up = p.wall_of_in_song((24_000 - p.in_start_ms) as f64) as i64 - 1_000;
            assert!(p.out_eq.is_none() && p.noise.is_none() && p.high_pass.is_none_or(|h| h.end_ms >= up), "{p:?}");
            assert!(p.low_pass.is_none_or(|l| l.start_ms >= up.min(p.out_fade_start_ms)) && p.bass_swap.is_none_or(|b| b.at_ms + b.len_ms >= up.min(p.out_fade_start_ms)), "{p:?}");
        }
    }

    /// At 170 BPM a bar is 1.4 seconds: what an effect does over a bar or two is heard as an edge there. Whatever the
    /// tempo, no filter runs faster than [`SWEEP_OCTAVES`].
    #[test]
    fn effects_take_their_time_at_any_tempo() {
        let heard = |hz: f32| hz.clamp(SWEEP_HEARD_HZ.0, SWEEP_HEARD_HZ.1);
        let mut filters = 0;
        for (out, inc) in [(90.0, 92.0), (128.0, 128.0), (128.0, 160.0), (174.0, 172.0), (174.0, 120.0), (200.0, 198.0)] {
            for key in [0, 1, 5] {
                let sung = |t: TrackAnalysis, on: bool| if on { TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 236_000, ..t } } else { t };
                for (sing_a, sing_b, drop) in [(false, false, 0), (true, false, 0), (true, true, 0), (false, false, 30_000)] {
                    let a = profiled(sung(track(out), sing_a), band);
                    let b = profiled(TrackAnalysis { key: camelot(key, false), drop_ms: drop, ..sung(track(inc), sing_b) }, band);
                    for s in [dj_apart(), AutoMixSettings::default()] {
                        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                        if matches!(p.kind, TransitionKind::EchoOut | TransitionKind::FilterOut | TransitionKind::Brake | TransitionKind::LoopRamp) {
                            continue;
                        }
                        for f in [p.low_pass, p.high_pass, p.in_low_pass, p.in_high_pass].into_iter().flatten() {
                            let speed = (heard(f.to_hz) / heard(f.from_hz)).log2().abs() * 1000.0 / (f.end_ms - f.start_ms).max(1) as f32;
                            assert!(speed <= SWEEP_OCTAVES + 0.02, "{speed:.2} octaves a second, {out} into {inc}: {f:?} in {}", p.reason);
                            filters += 1;
                        }
                    }
                }
            }
        }
        assert!(filters > 60, "only {filters} filters to check");
    }

    #[test]
    fn vocal_notes_follow_the_finished_cues_even_if_the_filter_changes() {
        use crate::types::{HeldBack, Part};
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 234_000, ..track(120.0) });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 500, vocal_end_ms: 100_000, ..track(120.0) });
        let mut p = blank(TransitionKind::BeatMatched, 230_000, 0, 6_000, "on a phrase line".into());
        separate_in_fade(&mut p, &dj(), true);
        p.reason += ", same key";
        let note = |mut m: TransitionPlan| {
            let before = m.clone();
            describe_voices(&mut m, Some((&a, &b)));
            assert_eq!(m, TransitionPlan { reason: m.reason.clone(), ..before });
            m.reason
        };
        assert_eq!(note(p.clone()), "on a phrase line, vocals overlap, same key");
        p.vocal_duck = None;
        assert_eq!(note(p.clone()), "on a phrase line, vocals overlap, same key");
        let held = HeldBack { part: Part::Voice, from_ms: 0, at_ms: 4_000, db: -60.0 };
        assert_eq!(note(TransitionPlan { held_back: Some(held), ..p.clone() }), "on a phrase line, same key");
        assert_eq!(note(TransitionPlan { out_unsung_from_ms: Some(230_000), ..p.clone() }), "on a phrase line, same key");
        p.in_delay_ms = 4_000;
        assert_eq!(note(p), "on a phrase line, same key");
    }

    #[test]
    fn filters_reduce_competing_vocals_and_gaps_shorten() {
        // Both sing: a short beat-matched mix, incoming voice ducked until the swap, outgoing thinned after it.
        let sung = |t: TrackAnalysis| TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 238_500, ..t };
        let (a, b) = (sung(track(128.0)), sung(track(128.0)));
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(!p.reason.contains("voices kept apart"), "{}", p.reason);
        assert_eq!(p.reason.matches(VOCALS_OVERLAP).count(), 1, "{}", p.reason);
        assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
        let swap = swap_at(&p);
        assert!(swap > 0 && p.duration_ms - swap >= (60_000.0f64 / 128.0) as i64, "{}", p.reason);
        let d = p.vocal_duck.expect(&p.reason);
        assert_eq!((d.until_ms, d.db), (swap, VOCAL_DUCK_DB), "{}", p.reason);
        assert!(d.release_ms > 0 && d.release_ms <= swap);
        let h = p.high_pass.expect(&p.reason);
        assert_eq!((h.start_ms, h.end_ms), (swap, p.duration_ms), "{}", p.reason);
        assert!(h.to_hz > h.from_hz && h.to_hz <= VOCAL_HP_TO_HZ, "as far as there is time: {h:?}");
        check_skip(&p, &a, &b, 240_000);
        // Filters off: a short mix, nothing to keep the voices apart.
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { filter_effects: false, ..Default::default() });
        assert_eq!((p.kind, p.vocal_duck), (TransitionKind::BeatMatched, None), "{}", p.reason);
        assert!(p.reason.contains("vocals overlap"), "{}", p.reason);
        let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!((p.vocal_duck, p.high_pass), (None, None), "{}", p.reason);
        // No grid: a fade, the outgoing song (sung to its end) held whole, the incoming voice ducked until it falls.
        let (a, b) = (TrackAnalysis { bpm: 0.0, outro_bpm: 0.0, ..a }, TrackAnalysis { bpm: 0.0, intro_bpm: 0.0, ..b });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::MixRampFade, "{}", p.reason);
        assert!(p.out_fade_start_ms > p.duration_ms / 2, "{}", p.reason);
        assert_eq!(p.vocal_duck.map(|d| d.until_ms), Some(p.out_fade_start_ms), "{}", p.reason);
        assert!(!p.reason.contains("voices kept apart"), "{}", p.reason);
        // Only one sings: the incoming voice is ducked under the outgoing line all the same.
        let p = plan(Some(&a), Some(&TrackAnalysis { vocal_end_ms: 0, ..b }), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.vocal_duck.map(|d| d.until_ms), Some(p.out_fade_start_ms), "{}", p.reason);
        // Loudness gap: short, unless the songs are leveled anyway.
        let b = TrackAnalysis { lufs: -2.0, ..track(128.0) };
        let long = AutoMixSettings { max_transition_s: 40.0, ..Default::default() };
        let leveled = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &long);
        let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings { match_loudness: true, ..long });
        assert!(leveled.duration_ms > p.duration_ms, "{}", leveled.reason);
        assert_eq!(p.kind, TransitionKind::BeatMatched);
        assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
        // Timbre mismatch: short.
        let b = TrackAnalysis { intro_centroid: 5000.0, ..track(128.0) };
        let p = plan(Some(&track(128.0)), Some(&b), 240_000, 240_000, &AutoMixSettings { max_transition_s: 40.0, ..Default::default() });
        assert_eq!(p.kind, TransitionKind::BeatMatched);
        assert!(p.duration_ms as f64 <= 8.25 * 4.0 * 60_000.0 / 128.0 + 1.0, "{}", p.reason);
    }

    /// A song in four whose first `quiet` bars play 12 dB under the rest, its drop after them.
    fn quiet_opening(quiet: i64) -> TrackAnalysis {
        let t = track(128.0);
        let bar = bar_ms(&t);
        let bars = (0..32).map(|i| crate::types::BarProfile {
            start_ms: (120.0 + i as f64 * bar).round() as i64, level_db: if i < quiet { -12.0 } else { 0.0 }, pulse: 1.0, ..Default::default()
        }).collect();
        TrackAnalysis { intro_bars: bars, drop_ms: (120.0 + quiet as f64 * bar).round() as i64, intro_end_ms: (120.0 + quiet as f64 * bar).round() as i64, ..t }
    }

    /// A quiet opening is turned up to be heard beside the old song, up to the drop, and never over it. The old one makes
    /// the rest of the room, and never comes back up.
    #[test]
    fn a_quiet_opening_is_heard_under_the_old_song() {
        let bar = bar_ms(&track(128.0));
        let edge = |level: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: vec![40; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { tail: Some(edge(&|_| 24)), ..profiled(track(128.0), band) };
        let drop = 120.0 + 8.0 * bar;
        // Fourteen dB under itself until the drop; and climbing up to it.
        for climb in [0.0, 12.0] {
            let quiet = move |i: usize| if i as f64 * 200.0 >= drop { 24 } else { (52.0 - 2.0 * climb * (i as f64 * 200.0 / drop).powi(3)) as u8 };
            let b = TrackAnalysis { head: Some(edge(&quiet)), ..quiet_opening(8) };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
            let ride = p.fader_ride.expect(&p.reason);
            assert!(!ride.outgoing && (1.0..=7.0).contains(&ride.db) && ride.window.end_ms == swap_at(&p), "{ride:?}");
            assert!(p.out_eq.is_none_or(|e| e.bands().iter().flatten().all(|b| b.db < 0.0)), "{:?}", p.out_eq);
            let gains = super::super::mixer::deck_gains(&p);
            for t in (p.in_fade_end_ms..ride.window.start_ms).step_by(200) {
                let (_, up) = gains(t as f64);
                let at = (p.in_start_ms as f64 + p.in_song_ms(t as f64)) as usize / 200;
                let over = 20.0 * up.log10() - f64::from(quiet(at)) / 2.0 + 12.0;
                assert!(over <= 3.0, "{over:.1} dB over the old song at {t}: {}", p.reason);
            }
            assert!(bridge::together(&p, &a, &b).unwrap() >= 3.0, "{}", p.reason);
        }
        // One that plays on as quietly after the drop, its bass under it now, is not heard to sink there.
        let flute = |i: usize| if i as f64 * 200.0 >= drop { 40 } else { 52 };
        let percent = (0..Edge::LEVELS).map(|i| if i as f64 * 200.0 >= drop { 80 } else { 5 }).collect();
        let b = TrackAnalysis { head: Some(Edge { bass_percent: percent, ..edge(&flute) }), ..quiet_opening(8) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.fader_ride.is_none_or(|r| r.outgoing || r.db <= 4.5), "{:?}: {}", p.fader_ride, p.reason);
    }

    /// An opening with a bass of its own takes over before the drop, so that both songs are heard for longer; one
    /// without waits for it.
    #[test]
    fn a_bass_line_in_the_opening_takes_over_before_the_drop() {
        let bar = bar_ms(&track(128.0));
        let edge = |level: &dyn Fn(usize) -> u8, bass: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: (0..Edge::LEVELS).map(bass).collect(), ..Edge::default() };
        let a = TrackAnalysis { tail: Some(edge(&|_| 24, &|_| 60)), ..profiled(track(128.0), band) };
        let drop = 120.0 + 16.0 * bar;
        let opens = |bass: u8| {
            let b = TrackAnalysis { head: Some(edge(&|i| if i as f64 * 200.0 >= drop { 24 } else { 34 }, &|i| if i as f64 * 200.0 >= drop { 60 } else { bass })), ..quiet_opening(16) };
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
            let lands = p.wall_of_in_song(drop - p.in_start_ms as f64);
            (lands - swap_at(&p) as f64) / bar
        };
        let (sooner, waits) = (opens(70), opens(5));
        assert!((1.9..=8.1).contains(&sooner) && (sooner - sooner.round()).abs() < 0.05, "{sooner:.2} bars before the drop");
        assert!(waits.abs() < 0.3, "{waits:.2} bars before the drop");
    }

    /// A bass line that starts late in the opening takes over on the bar it starts on, not before: bars without one do not
    /// pass for the loud one after them.
    #[test]
    fn a_bass_line_takes_over_on_the_bar_it_comes_in_on() {
        let bar = bar_ms(&track(128.0));
        let edge = |level: &dyn Fn(usize) -> u8, bass: &dyn Fn(usize) -> u8| Edge { levels: (0..Edge::LEVELS).map(level).collect(), bass_percent: (0..Edge::LEVELS).map(bass).collect(), ..Edge::default() };
        let a = TrackAnalysis { tail: Some(edge(&|_| 24, &|_| 60)), ..profiled(track(128.0), band) };
        let drop = 120.0 + 16.0 * bar;
        let comes_in = |i: usize| i as f64 * 200.0 >= drop - bar - 100.0;
        let b = TrackAnalysis { head: Some(edge(&|i| if comes_in(i) { 24 } else { 34 }, &|i| if comes_in(i) { 70 } else { 2 })), ..quiet_opening(16) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("in on the drop"), "{}", p.reason);
        let sooner = (p.wall_of_in_song(drop - p.in_start_ms as f64) - swap_at(&p) as f64) / bar;
        assert!((sooner - 1.0).abs() < 0.2, "{sooner:.2} bars before the drop: {}", p.reason);
    }

    /// A song that plays on to its end is let go while it does, slowly and after its bass, not run out.
    #[test]
    fn a_song_is_left_while_it_still_plays() {
        let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![50; Edge::LEVELS], ..Edge::default() });
        let a = TrackAnalysis { tail: edge(24), ..profiled(track(128.0), band) };
        let b = TrackAnalysis { head: edge(24), ..quiet_opening(8) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && bridge::plays_on(&p, &a, (p.out_fade_start_ms + p.out_fade_end_ms) / 2), "{}", p.reason);
        assert!(p.out_fade_end_ms - swap_at(&p) >= 7_000 && p.out_fade_end_ms - p.out_fade_start_ms >= 3_500, "{p:?}");
    }

    /// Singing to its last bar, the old song comes down over its last bars under the next one, every word still heard, and
    /// is not gone at full level.
    #[test]
    fn a_song_that_sings_to_its_end_comes_down_before_it() {
        let edge = |note: usize| Some(Edge { levels: vec![24; Edge::LEVELS], bass_percent: vec![50; Edge::LEVELS], harmony: (0..12).map(|n| f32::from(u8::from(n == note))).collect(), ..Edge::default() });
        // Few songs have bars of whole milliseconds.
        for bpm in [120.0, 121.3] {
            let bar = 240_000.0 / bpm;
            let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(0), ..track(bpm) });
            let b = profiled(TrackAnalysis { vocal_start_ms: 40_000, vocal_end_ms: 200_000, intro_end_ms: 120 + (8.0 * bar) as i64, head: edge(6), ..track(bpm) }, band);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched(), "{}", p.reason);
            let gains = super::super::mixer::deck_gains(&p);
            let last = p.wall_of_out_heard((a.vocal_end_ms - 300 - p.out_start_ms) as f64);
            let db = 20.0 * gains(last).0.log10();
            assert!((-13.0..=-3.0).contains(&db), "{db:.1} dB at its last word at {bpm} BPM: {p:?}");
            assert!(20.0 * gains(last - 3.75 * bar).0.log10() >= -1.0, "{p:?}");
        }
    }

    /// Two voices about as loud as each other are heard as a clash: a DJ's mix over a singer who goes on to the end is one
    /// where the next one is not yet singing, or well under it.
    #[test]
    fn two_voices_do_not_clash_where_the_opening_has_none() {
        let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![40; Edge::LEVELS], ..Edge::default() });
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(24), ..track(120.0) });
        let sings = 120 + 8 * 2_000;
        let b = sung_bars(TrackAnalysis { vocal_start_ms: sings, vocal_end_ms: 200_000, intro_end_ms: 120 + 4 * 2_000, head: edge(24), ..track(120.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.duration_ms >= 16_000, "{}", p.reason);
        assert!(bridge::voices_clash(&p, &a, &b) <= 2.5, "{:.1} s: {}", bridge::voices_clash(&p, &a, &b), p.reason);
    }

    /// Over a singer who goes on to the end, the next song plays as an instrumental, and its own singer comes in on a bar
    /// once the last line is over.
    #[test]
    fn the_next_singer_waits_for_the_last_line() {
        let edge = |level: u8| Some(Edge { levels: vec![level; Edge::LEVELS], bass_percent: vec![40; Edge::LEVELS], ..Edge::default() });
        let a = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, tail: edge(24), ..track(120.0) });
        let b = sung_bars(TrackAnalysis { vocal_start_ms: 120 + 2_000, vocal_end_ms: 200_000, intro_end_ms: 120 + 8 * 2_000, head: edge(24), ..track(120.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        let held = p.held_back.filter(|h| h.part == crate::types::Part::Voice).expect(&p.reason);
        assert!(p.kind.beat_matched() && p.duration_ms >= 16_000 && held.at_ms <= p.duration_ms, "{}", p.reason);
        assert_eq!(moves::lead_overlap(&p, &a, &b), 0.0, "{held:?}: {}", p.reason);
        let song = p.in_start_ms as f64 + p.in_song_ms(held.at_ms as f64);
        let beats = (song - 120.0) / 2_000.0;
        assert!((beats - beats.round()).abs() < 0.02 || held.at_ms == p.duration_ms, "on a bar: {song}");
        // Singing from its first bar, over a song let down slowly while it still sings, it waits for the last word too.
        let sings = sung_bars(TrackAnalysis { vocal_start_ms: 120, intro_end_ms: 0, drop_ms: 0, ..b.clone() });
        let p = plan(Some(&a), Some(&sings), 240_000, 240_000, &dj());
        let held = p.held_back.filter(|h| h.part == crate::types::Part::Voice).expect(&p.reason);
        assert!(p.out_start_ms as f64 + p.out_heard_ms(held.at_ms as f64) >= 238_000.0 - 500.0, "{p:?}");
        // A song made for a gentle fade keeps its singer.
        assert!(plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).held_back.is_none());
    }

    /// A DJ may leave where one of the last phrases ends, off a full bar: the song made over to end there.
    #[test]
    fn a_dj_leaves_a_phrase_sooner_for_a_mix() {
        let phrases = |i: usize| BarProfile { change: if i % 8 == 4 { 1.0 } else { 0.0 }, voice: if (4..6).contains(&(i % 8)) { 0.0 } else { 1.0 }, ..band(i) };
        let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, last_drop_ms: 235_000, ..track(120.0) }, phrases);
        let sooner = left_sooner(&a, 240_000, false);
        assert!(!sooner.is_empty());
        for (left, at, cost) in &sooner {
            let at = *at;
            assert!((SOONER_MS.0..=SOONER_MS.1).contains(&(a.silence_end_ms - at)) && left.vocal_end_ms <= at && left.last_drop_ms == 0 && *cost > 0.0, "{at}: {left:?}");
        }
        // Not off a breakdown, nor through a word whose time is known.
        let quiet = profiled(a.clone(), |i| BarProfile { level_db: -12.0, ..phrases(i) });
        assert!(left_sooner(&quiet, 240_000, false).is_empty());
        let words = TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms: 10_000, end_ms: 238_000 }], ..a };
        assert!(left_sooner(&words, 240_000, false).is_empty());
    }

    /// Sung to the end and slowing for its last bars, a song has neither a bar without its singer nor a beat to stay on: a DJ
    /// is out between two of its lines while it still keeps time.
    #[test]
    fn a_song_that_slows_as_it_sings_is_left_before_it_slows() {
        let slows = 120 + 430 * 500;
        let slowing = |k: i64| if k <= 430 { 0.0 } else { (1..=(k - 430)).map(|j| 500.0 * 0.015 * j as f64).sum::<f64>() };
        let mut beats = beats_at(178_000.0, 260_000.0, slowing);
        beats.retain(|x| x.at_ms <= 238_000);
        let sung = |i: usize| BarProfile { change: if i % 8 == 4 { 1.0 } else { 0.0 }, voice: 1.0, ..band(i) };
        let a = profiled(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_000, outro_beats: beats, ..track(120.0) }, sung);
        let b = TrackAnalysis { intro_beats: beats_at(100.0, 60_000.0, |_| 0.0), ..track(120.0) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.out_start_ms + p.out_heard_ms(p.duration_ms as f64) as i64 <= slows + 250, "{p:?}");
        assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 2_000, "let go over bars: {p:?}");
    }

    /// Singing from its first beat, the next song still comes up under the old one and lands on its drop: started cold on
    /// that beat, it is just there.
    #[test]
    fn a_song_that_opens_singing_lands_on_its_drop() {
        // Loud enough from its start to be no quiet opening.
        let opening = |i: usize| BarProfile { level_db: if i < 8 { -3.0 } else { 0.0 }, voice: 1.0, ..band(i) };
        let drop = 120 + 8 * 2_000;
        let b = profiled(TrackAnalysis { vocal_start_ms: 120, vocal_end_ms: 200_000, drop_ms: drop, intro_end_ms: drop, ..track(120.0) }, opening);
        for sung_to in [0, 230_000] {
            let sung = |i: usize| BarProfile { voice: if sung_to > 0 { 1.0 } else { 0.0 }, ..band(i) };
            let a = profiled(TrackAnalysis { vocal_start_ms: if sung_to > 0 { 10_000 } else { 0 }, vocal_end_ms: sung_to, ..track(120.0) }, sung);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            let lands = p.bass_swap.map_or(0.0, |x| p.in_start_ms as f64 + p.in_song_ms((x.at_ms + x.len_ms) as f64));
            assert!(p.kind.beat_matched() && (lands - drop as f64).abs() < 600.0, "sung to {sung_to}, bass from {lands:.0}: {}", p.reason);
        }
    }

    /// Nothing rings or echoes in a DJ's mix on one beat, whatever the two songs leave open: a room fed by the whole mix
    /// is heard as a pulsing haze over it. And every word of the old song is heard: let down slowly, it is less than
    /// halfway down by the last one.
    #[test]
    fn a_mix_on_one_beat_is_the_two_songs_alone() {
        for (quiet, sung_to) in [(8, 0), (8, 234_000), (2, 236_000), (0, 238_000)] {
            let uneven = |i: usize| BarProfile { level_db: if i % 4 == 3 { -4.0 } else { 0.0 }, voice: if sung_to > 0 { 1.0 } else { 0.0 }, ..band(i) };
            let a = profiled(TrackAnalysis { vocal_start_ms: if sung_to > 0 { 10_000 } else { 0 }, vocal_end_ms: sung_to, ..track(128.0) }, uneven);
            let p = plan(Some(&a), Some(&quiet_opening(quiet)), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched(), "{}", p.reason);
            assert!(p.reverb.is_none() && p.echo.is_none() && p.room_tail_ms == 0, "{p:?}");
            if sung_to > 0 {
                let last = p.wall_of_out_heard((sung_to - p.out_start_ms) as f64);
                let db = 20.0 * super::super::mixer::deck_gains(&p)(last - 300.0).0.log10();
                assert!(db >= -6.0 || (p.out_fade_end_ms - p.out_fade_start_ms) <= MIN_FADE_MS && last <= p.out_fade_end_ms as f64 + 300.0, "its last word at {last:.0}, {db:.1} dB: {p:?}");
            }
        }
    }

    /// Two bars of three go over one of four: a DJ has the bars of the two songs start together, whatever is counted in
    /// them.
    #[test]
    fn a_song_in_three_is_mixed_over_one_in_four() {
        // 160 beats a minute in three: a bar of four at 106.7 for every two of its bars.
        let beat = 60_000.0 / 160.0;
        let three = |from: f64, to: f64| -> Vec<crate::types::Beat> {
            (0..).map(|k| (k, 120.0 + k as f64 * beat)).skip_while(|x| x.1 < from).take_while(|x| x.1 < to).map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 3 == 0, sure: true }).collect()
        };
        let waltz = TrackAnalysis { beats_per_bar: 3, outro_beats: three(178_000.0, 238_000.0), intro_beats: three(0.0, 60_000.0), ..track(160.0) };
        let four = in_fours(&waltz, true).unwrap();
        assert!((four.bpm - 160.0 * 4.0 / 6.0).abs() < 1e-9 && bar_beats(&four) == 4);
        assert!(four.outro_beats.windows(2).all(|w| ((w[1].at_ms - w[0].at_ms) as f64 - 1.5 * beat).abs() <= 1.5));
        assert!(four.outro_beats.iter().filter(|b| b.downbeat).all(|b| waltz.outro_beats.iter().any(|x| x.downbeat && x.at_ms == b.at_ms)), "its bars start on its own");
        for (a, b) in [(waltz.clone(), track(104.0)), (track(104.0), waltz)] {
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched(), "{}", p.reason);
            assert!(!plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).kind.beat_matched(), "a DJ's trick");
        }
    }

    /// A band easing off by a few percent at its end is mixed over, its beats followed; one that slows for good is not.
    #[test]
    fn a_dj_mixes_over_a_band_easing_off() {
        let slowing = |by: f64| {
            let mut t = 178_000.0;
            let beats: Vec<_> = (0..118).map(|k| {
                t += 500.0 * (1.0 + by * ((k as f64 - 90.0) / 28.0).clamp(0.0, 1.0));
                crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: true }
            }).collect();
            profiled(TrackAnalysis { outro_beats: beats, stability: 0.75, outro_stability: 0.75, silence_end_ms: 238_000, ..track(120.0) }, band)
        };
        let slows = |by: f64, least: f64| end_grid(&slowing(by), true).2.unwrap().slows_from(4, least).is_some();
        assert!(slows(0.045, super::super::curve::SLOWS_BY) && !slows(0.045, super::super::curve::SLOWS_FAR) && slows(0.2, super::super::curve::SLOWS_FAR));
        let b = profiled(track(122.0), band);
        let p = plan(Some(&slowing(0.045)), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
    }

    #[test]
    fn the_first_kick_answers_the_last_bar_of_a_slowdown() {
        use crate::types::{Beat, VocalSpan};
        // A 120 bpm band slows to 80 and stops on beat four.
        let mut at = 177_750;
        let beats = (0..104).map(|k| {
            at += 500 + 10 * (k - 78i64).max(0);
            Beat { at_ms: at, downbeat: k % 4 == 0, sure: true }
        }).collect();
        let mut a = TrackAnalysis {
            outro_beats: beats, exit_ms: at, stability: 0.95, outro_stability: 0.95,
            vocal_start_ms: 8_000, vocal_end_ms: at - 1_500, ..track(120.0)
        };
        let hit = 15_120;
        let mut parts = vec![120; 4 * Edge::LEVELS];
        parts[(hit / Edge::LEVEL_MS) as usize..Edge::LEVELS].fill(22);
        parts[3 * Edge::LEVELS..].fill(36);
        let mut b = profiled(TrackAnalysis {
            intro_beats: (0..80).map(|k| Beat { at_ms: 120 + k * 750, downbeat: k % 4 == 0, sure: true }).collect(),
            head: Some(Edge { parts, levels: vec![30; Edge::LEVELS], ..Edge::default() }),
            vocal_start_ms: 400, vocal_end_ms: 212_000, drop_ms: hit, ..track(80.0)
        }, |i| if i < 5 { BarProfile { voice: 0.8, level_db: -10.0, low_db: -35.0, ..band(i) } } else { band(i) });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s);
        let p = mix(&a, &b, &dj());
        assert_eq!(p.out_start_ms + p.in_delay_ms + hit - p.in_start_ms, at + 750, "{p:?}");
        assert_eq!(p.tempo_ratio, 1.0);
        assert_eq!(p.takeover_ms, Some(hit - p.in_start_ms));
        assert!(p.out_fade_end_ms > hit - p.in_start_ms);
        check_skip(&p, &a, &b, 240_000);
        let original = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| {
            let other = mix(a, b, s);
            assert_ne!((other.in_start_ms, other.out_start_ms), (p.in_start_ms, p.out_start_ms));
        };
        original(&a, &b, &AutoMixSettings { max_transition_s: 4.0, ..dj() });
        original(&a, &b, &AutoMixSettings { beat_match: false, ..dj() });
        b.intro_beats[20].sure = false;
        original(&a, &b, &dj());
        b.intro_beats[20].sure = true;
        a.outro_beats.last_mut().unwrap().sure = false;
        original(&a, &b, &dj());
        a.outro_beats.last_mut().unwrap().sure = true;
        b.vocals.push(VocalSpan { start_ms: 400, end_ms: 2_000 });
        original(&a, &b, &dj());
    }

    /// Songs gridded by their beats are checked against them once they have met halfway, not refused before.
    #[test]
    fn beats_meet_halfway_too() {
        let beats = |bpm: f64, from: f64, to: f64| -> Vec<crate::types::Beat> {
            let beat = 60_000.0 / bpm;
            (0..).map(|k| 120.0 + k as f64 * beat).skip_while(|t| *t < from).take_while(|t| *t < to).enumerate().map(|(k, t)| crate::types::Beat { at_ms: t.round() as i64, downbeat: k % 4 == 0, sure: true }).collect()
        };
        let ungridded = |t: TrackAnalysis| TrackAnalysis { bpm_confidence: 0.1, outro_bpm_confidence: 0.1, intro_bpm_confidence: 0.1, ..t };
        let a = ungridded(TrackAnalysis { outro_beats: beats(128.0, 178_000.0, 238_000.0), ..track(128.0) });
        let b = ungridded(TrackAnalysis { intro_beats: beats(112.0, 0.0, 60_000.0), ..track(112.0) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("meeting halfway"), "{}", p.reason);
    }

    #[test]
    fn a_dj_cues_a_long_quiet_opening_in_close_to_its_drop() {
        // Six bars of mix at most: too few to lead up to the drop from the song's start.
        let short = AutoMixSettings { max_transition_s: 12.0, ..dj() };
        let (a, far) = (track(128.0), quiet_opening(20));
        let p = plan(Some(&a), Some(&far), 240_000, 240_000, &short);
        assert!(p.reason.contains("in on the drop") && p.in_start_ms > MAX_SKIP_MS, "{}", p.reason);
        check_skip(&p, &a, &far, 240_000);
        // Not over singing, not past a longer opening, and not in the short blend.
        let mut sung = far.clone();
        sung.intro_bars.iter_mut().take(12).for_each(|x| x.voice = 0.8);
        (sung.vocal_start_ms, sung.vocal_end_ms) = (120, 230_000);
        let long = TrackAnalysis { duration_ms: 170_000, silence_end_ms: 169_000, ..quiet_opening(30) };
        for (b, s) in [(&sung, short.clone()), (&long, short.clone()), (&far, AutoMixSettings::default())] {
            let p = plan(Some(&a), Some(b), 240_000, b.duration_ms, &s);
            assert!(p.in_start_ms - b.silence_start_ms <= MAX_SKIP_MS, "{}", p.reason);
        }
    }

    #[test]
    fn a_dj_hits_with_the_next_song_where_no_tempo_fits() {
        // Twelve quiet bars before the drop; nothing in common with the last song's tempo.
        let a = profiled(track(128.0), band);
        let drop = 120 + (12.0 * 4.0 * 60_000.0 / 95.0f64).round() as i64;
        let b = profiled(loose(TrackAnalysis { intro_end_ms: drop, drop_ms: drop, ..track(95.0) }), |i| if i < 12 { crate::types::BarProfile { level_db: -14.0, low_db: -18.0, ..band(i) } } else { band(i) });
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj_apart());
        // Whatever leads up to it, the old song is out by the hit, its last note ringing on.
        let hit = (p.in_delay_ms + drop - p.in_start_ms) as f64;
        assert!(p.reason.contains("hit") && p.tempo_ratio == 1.0 && (p.in_delay_ms as f64 - 60.0..=p.out_fade_end_ms as f64).contains(&hit), "{hit}: {p:?}");
        assert!(p.echo.is_some() || p.reverb.is_some());
        check_skip(&p, &a, &b, 240_000);
        // Not in the short blend.
        assert!(!plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings::default()).reason.contains("hit"));
        // Sung to its last word: a room, for an echo would stutter it.
        let sung = sung_bars(TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 238_400, ..track(128.0) });
        let p = plan(Some(&sung), Some(&b), 240_000, 240_000, &dj_apart());
        assert!(p.echo.is_none(), "{}", p.reason);
    }

    /// The switch by itself: the next song hits on a beat of the old one, whose drums end there and whose room goes on
    /// over it.
    #[test]
    fn a_switch_lands_on_the_hit_and_the_old_song_rings_over_it() {
        let a = profiled(track(128.0), band);
        let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
        let b = profiled(TrackAnalysis { intro_end_ms: drop, drop_ms: drop, ..track(94.0) }, |i| if i < 8 { crate::types::BarProfile { level_db: -14.0, low_db: -18.0, ..band(i) } } else { band(i) });
        let p = moves::segues(&unmatched(&a, &b, &dj())).into_iter().filter(|m| m.plan.reason.contains("on its hit")).max_by(|x, y| x.worth.total_cmp(&y.worth)).unwrap().plan;
        let lands = p.in_delay_ms + drop - p.in_start_ms;
        assert!(p.tempo_ratio == 1.0 && (p.out_fade_start_ms..=p.out_fade_end_ms).contains(&lands), "{lands}: {p:?}");
        assert!(on_downbeat(&a, (p.out_start_ms + lands) as f64), "{p:?}");
        let send = p.reverb.expect("a room").send;
        assert!(send.start_ms < lands && p.duration_ms - lands >= 4_000, "{p:?}");
    }

    /// Half a minute of a quiet outro nobody sings in is not what a DJ switches out of.
    #[test]
    fn a_switch_leaves_a_song_before_its_long_quiet_outro() {
        let song = profiled(track(128.0), band);
        let last = song.outro_bars.len();
        let quiet = |bars: usize| {
            let mut a = song.clone();
            a.outro_bars[last - bars..].iter_mut().for_each(|x| x.level_db = -8.0);
            a
        };
        let b = profiled(track(94.0), band);
        let leaves = |a: &TrackAnalysis| {
            let p = switched(a, &b);
            p.out_start_ms + p.in_delay_ms
        };
        let a = quiet(16);
        assert!((leaves(&a) - a.outro_bars[last - 16].start_ms).abs() <= 60, "{} for {}", leaves(&a), a.outro_bars[last - 16].start_ms);
        // Sung, it is a verse.
        let mut sung = quiet(16);
        sung.outro_bars[last - 16..last - 2].iter_mut().for_each(|x| x.voice = 1.0);
        (sung.vocal_start_ms, sung.vocal_end_ms) = (10_000, sung.outro_bars[last - 2].start_ms);
        assert!(leaves(&sung) > sung.outro_bars[last - 10].start_ms, "{}", leaves(&sung));
    }

    /// Ends at `full` ms at full level, its singer with it from 200 s on, and after that `rings` ms are heard 8 dB down.
    fn finishing(full: i64, rings: i64) -> TrackAnalysis {
        let step = |ms: i64| ((ms - (240_000 - Edge::LEVELS as i64 * Edge::LEVEL_MS)) / Edge::LEVEL_MS) as usize;
        let mut levels = vec![22; Edge::LEVELS];
        levels[step(full)..].fill(38);
        levels[step(full + rings)..].fill(180);
        let mut voice = vec![30; Edge::LEVELS];
        voice[step(full)..].fill(180);
        let parts = [vec![30; 3 * Edge::LEVELS], voice].concat();
        let song = TrackAnalysis { lufs: -11.0, vocal_start_ms: 200_000, vocal_end_ms: full, silence_end_ms: full + rings, tail: Some(Edge { levels, parts, ..Edge::default() }), ..track(128.0) };
        let mut song = profiled(song, band);
        song.outro_bars.iter_mut().filter(|x| x.start_ms >= full - 200).for_each(|x| (x.level_db, x.voice) = (-8.0, 0.0));
        song
    }

    /// Listeners called a switch right after the last word, over a last chord still to come, cut off.
    #[test]
    fn a_switch_lets_a_song_finish() {
        let b = profiled(track(94.0), band);
        let last = profiled(track(128.0), band).outro_bars.iter().rev().nth(4).expect("bars").start_ms;
        let a = finishing(last, 4_000);
        let p = switched(&a, &b);
        let hit = hits_at(&p, b.beat_offset_ms as i64);
        assert!((last + 1_200..=last + 4_600).contains(&hit), "{} ms after the last word: {}", hit - last, p.reason);
        assert!(p.reverb.is_some() && p.echo.is_none(), "its last chord rings on: {}", p.reason);
        // The first downbeat arrives whole on a beat of the last chord, even with a short ramp before it.
        assert_eq!(p.in_fade_end_ms, hit - p.out_start_ms);
        let beats = (hit as f64 - a.beat_offset_ms) * a.bpm / 60_000.0;
        assert!((beats - beats.round()).abs() < 0.01 && p.fader_ride.is_none(), "{p:?}");
        // Nothing of it before its hit: a listener took a bar of fill in that pause for a broken loop.
        let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
        let quiet = profiled(TrackAnalysis { drop_ms: drop, intro_end_ms: drop, ..track(94.0) }, |i| if i < 8 { crate::types::BarProfile { level_db: -14.0, ..band(i) } } else { band(i) });
        let p = switched(&a, &quiet);
        assert!((last + 1_200..=last + 4_600).contains(&hits_at(&p, drop)), "{}: {p:?}", hits_at(&p, drop) - last);
    }

    #[test]
    fn a_rejected_switch_leaves_the_other_bars_in_contention() {
        let a = finishing(232_000, 6_000);
        let head = Edge { levels: vec![20; Edge::LEVELS], parts: vec![28; 4 * Edge::LEVELS], ..Edge::default() };
        let b = profiled(TrackAnalysis { head: Some(head), ..track(94.0) }, band);
        let s = dj();
        let pair = unmatched(&a, &b, &s);
        let ear = ear::Ear::of(&a, &b).unwrap();
        let best = clean_switch(&pair, Some(&ear), |_| true).unwrap().plan;
        let later = clean_switch(&pair, Some(&ear), |x| x.plan.out_start_ms != best.out_start_ms);
        assert!(later.is_some_and(|m| m.plan.out_start_ms != best.out_start_ms));
    }

    #[test]
    fn a_held_solo_line_leaves_a_hole_before_a_whole_verse_is_lost() {
        let a = finishing(229_000, 8_000);
        let mut mix = blank(TransitionKind::BeatMatched, 206_000, 0, 18_000, String::new());
        mix.in_fade_end_ms = 1_000;
        mix.out_fade_start_ms = 16_000;
        mix.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Voice, from_ms: 4_600, at_ms: 8_400, db: -60.0 });
        let switch = |a: &TrackAnalysis, backing: u8| {
            let mut parts = vec![30; 4 * Edge::LEVELS];
            for band in parts[..3 * Edge::LEVELS].chunks_mut(Edge::LEVELS) {
                band[25..40].fill(backing);
            }
            parts[3 * Edge::LEVELS..].fill(180);
            parts[3 * Edge::LEVELS + 25..3 * Edge::LEVELS + 40].fill(30);
            let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
            let b = profiled(TrackAnalysis {
                lufs: a.lufs, vocal_start_ms: 5_000, vocal_end_ms: 8_000, head: Some(head), ..track(120.)
            }, band);
            let ear = ear::Ear::of(a, &b).unwrap();
            let heard = ear.hear(&mix);
            assert!(heard.holes_s < MISSED_S && heard.voices_s < CLASH_LEAST_S, "{heard:?}");
            clearer_switch(&mix, a, &b, FOUR_MINUTES, &dj(), &ear)
        };
        assert!(switch(&a, 24).is_none(), "strong backing carries the overlap");
        assert!(switch(&a, 180).is_some_and(|p| p.held_back.is_none() && p.in_start_ms < 5_000));
        // The last line is sung quietly over a dying chord. The drop
        // in level before the fader moves belongs to the recording.
        let mut a = a;
        let tail = a.tail.as_mut().unwrap();
        tail.levels[215..285].fill(44);
        tail.levels[244..250].fill(22);
        for part in tail.parts.chunks_mut(Edge::LEVELS).take(3) {
            part[215..285].fill(56);
            part[244..250].fill(30);
        }
        tail.parts[3 * Edge::LEVELS + 215..3 * Edge::LEVELS + 245].fill(50);
        let p = switch(&a, 180).expect("keep the last quiet line");
        assert!(p.out_start_ms + p.out_fade_end_ms >= a.vocal_end_ms && p.in_start_ms < 5_000 && p.held_back.is_none(), "{p:?}");
        a.vocal_end_ms = a.silence_end_ms;
        assert!(switch(&a, 180).is_some(), "the timestamp runs into the instrumental tail");
    }

    #[test]
    fn a_quick_bass_handoff_can_keep_a_moderate_ride_under_a_long_pickup() {
        use crate::types::{FaderRide, Window};

        let a = track(120.);
        let b = TrackAnalysis { vocal_start_ms: 12_000, vocal_end_ms: 180_000, drop_ms: 24_000, ..track(120.) };
        let mut p = blank(TransitionKind::BeatMatched, 210_000, 0, 27_000, String::new());
        p.in_delay_ms = 2_000;
        p.in_fade_start_ms = 14_000;
        p.in_fade_end_ms = 18_000;
        p.bass_swap = Some(BassSwap { at_ms: 26_000, len_ms: 200, cut_hz: 180.0 });
        let window = Window { start_ms: 24_000, end_ms: 26_000 };
        p.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -6.0 });
        assert_eq!(buried_bars(&p, &a, &b), 0.0, "last beat before the drop");

        p.fader_ride.as_mut().unwrap().db = -9.0;
        assert_eq!(buried_bars(&p, &a, &b), 2.0, "two bars beyond the four-bar phrase");
        p.fader_ride.as_mut().unwrap().window = Window { start_ms: 20_000, end_ms: 22_000 };
        assert_eq!(buried_bars(&p, &a, &b), 0.0, "the singer is already back at full volume");
    }

    #[test]
    fn let_a_lone_shout_finish_before_a_quiet_pickup() {
        use crate::types::VocalSpan;
        let n = Edge::LEVELS;
        let edge = || Edge { levels: vec![30; n], bass_percent: vec![10; n], parts: vec![140; 4 * n], ..Edge::default() };
        let mut tail = edge();
        tail.parts[2 * n..3 * n].fill(32);
        tail.parts[3 * n + 247..3 * n + 254].fill(22);
        let mut a = profiled(TrackAnalysis {
            tail: Some(tail), vocal_start_ms: 10_000, vocal_end_ms: 230_800,
            vocals: vec![VocalSpan { start_ms: 229_400, end_ms: 230_800 }], ..track(120.)
        }, band);
        let mut head = edge();
        head.parts[2 * n..2 * n + 15].fill(36);
        head.parts[3 * n + 15..3 * n + 100].fill(26);
        let b = profiled(TrackAnalysis {
            head: Some(head), vocal_start_ms: 3_000, vocal_end_ms: 160_000, drop_ms: 24_120, ..track(120.)
        }, held_back);
        let mut m = blank(TransitionKind::BeatMatched, 207_000, 120, 32_000, String::new());
        m.out_unsung_from_ms = Some(228_000);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 10_000, 16_000);
        m.out_fade_start_ms = 24_000;
        let answer = |a: &TrackAnalysis, m: &TransitionPlan| {
            let ear = ear::Ear::of(a, &b).unwrap();
            clearer_switch(m, a, &b, FOUR_MINUTES, &dj(), &ear)
        };
        let q = answer(&a, &m).expect("do not remove the last call for a long fade over the first line");
        assert!(q.out_unsung_from_ms.is_none());
        assert!(q.out_start_ms + q.out_fade_start_ms >= a.vocal_end_ms);
        assert!(q.in_start_ms + q.in_fade_end_ms - q.in_delay_ms <= b.vocal_start_ms);
        a.vocals.insert(0, VocalSpan { start_ms: 217_000, end_ms: 227_000 });
        assert!(answer(&a, &m).is_none(), "a continuing verse needs the backing");
    }

    #[test]
    fn a_long_run_up_cannot_bury_the_lead_after_a_short_instrumental_pickup() {
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![22; n], parts: vec![30; 4 * n], ..Edge::default() };
        tail.parts[3 * n..].fill(180);
        let a = profiled(TrackAnalysis { tail: Some(tail), ..track(120.) }, band);
        let mut head = Edge { levels: vec![22; n], bass_percent: vec![0; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[2 * n..2 * n + 7].fill(36);
        head.parts[3 * n + 7..3 * n + 40].fill(26);
        head.parts[40..n].fill(28);
        let b = profiled(TrackAnalysis { head: Some(head), vocal_start_ms: 1_400, vocal_end_ms: 8_000, ..track(120.) }, band);
        let mut mix = blank(TransitionKind::BeatMatched, 220_000, 0, 16_000, String::new());
        mix.in_fade_start_ms = 9_000;
        mix.in_fade_end_ms = 11_000;
        mix.out_fade_start_ms = 11_000;
        let ear = ear::Ear::of(&a, &b).unwrap();
        let answer = |mix: &TransitionPlan| clearer_switch(mix, &a, &b, FOUR_MINUTES, &dj(), &ear);
        assert!(moves::solo_pickup(&b) && !moves::starts_solo(&b));
        let p = answer(&mix).expect("the singer was behind a closed fader for the entire phrase");
        assert!(p.in_start_ms + p.in_fade_end_ms - p.in_delay_ms <= b.vocal_start_ms, "{p:?}");
        mix.in_delay_ms = mix.in_fade_start_ms;
        assert!(answer(&mix).is_none(), "starting the deck later already keeps the singer");
    }

    #[test]
    fn a_last_word_can_finish_under_the_fade_to_clear_two_competing_lines() {
        let a = TrackAnalysis { vocal_end_ms: 234_000, ..track(120.) };
        let b = TrackAnalysis { vocal_start_ms: 2_500, vocal_end_ms: 180_000, ..track(90.) };
        let mut plan = blank(TransitionKind::ReverbWash, 232_000, 0, 4_000, String::new());
        plan.out_fade_start_ms = 1_000;
        plan.out_fade_end_ms = 2_500;
        let heard = ear::Heard { cut_s: 1.0, ..Default::default() };
        let old = ear::Heard { cut_s: 2.0, voices_s: 4.0, ..Default::default() };
        let keeps = |plan: &TransitionPlan, heard, old| {
            Switch { plan, heard, gap: 0.0, opening: 0.0, score: 0.0 }.keeps_lines(&a, &b, Some(old))
        };
        assert!(keeps(&plan, heard, old));
        assert!(!keeps(&plan, heard, ear::Heard { voices_s: 0.0, ..old }));
        assert!(!keeps(&plan, heard, ear::Heard { cut_s: 0.0, ..old }));
        assert!(!keeps(&plan, ear::Heard { voices_s: 1.0, ..heard }, old));
        let still_singing = finishing(237_000, 1_000);
        let early_mark = TrackAnalysis { vocal_end_ms: a.vocal_end_ms, ..still_singing };
        let candidate = Switch { plan: &plan, heard, gap: 0.0, opening: 0.0, score: 0.0 };
        assert!(!candidate.keeps_lines(&early_mark, &b, Some(old)), "the voice continues past the time on file");
        plan.out_fade_end_ms = 1_500;
        assert!(!keeps(&plan, heard, old), "the last word still needs to finish");
    }

    #[test]
    fn a_stretched_loop_is_no_reason_to_sing_over_the_last_word_and_then_cut_it() {
        let a = finishing(229_000, 8_000);
        let mut parts = vec![30; 4 * Edge::LEVELS];
        let voice = &mut parts[3 * Edge::LEVELS..];
        voice.fill(180);
        voice[55..60].fill(30);
        let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
        let b = profiled(TrackAnalysis {
            lufs: a.lufs, vocal_start_ms: 11_000, vocal_end_ms: 12_000, head: Some(head), ..track(120.)
        }, band);
        let mut mix = blank(TransitionKind::BeatMatched, 211_000, 0, 18_000, String::new());
        mix.in_fade_end_ms = 1_000;
        mix.out_fade_start_ms = 16_000;
        mix.in_loop = Some(crate::types::InLoop { ms: 4_000, repeats: 1 });
        mix.tempo_ratio = 1.1;
        let ear = ear::Ear::of(&a, &b).unwrap();
        let h = ear.hear(&mix);
        assert!(h.cut_s > LINE_LOST_S && (1.0..=CLASH_FREE_S).contains(&h.voices_s), "{h:?}");
        let other = clearer_switch(&mix, &a, &b, FOUR_MINUTES, &dj(), &ear).expect("try letting the opening play once");
        let heard = ear.hear(&other);
        assert!(heard.cut_s < h.cut_s && heard.voices_s < h.voices_s, "{heard:?}");
        mix.tempo_ratio = 1.0;
        let natural = ear.hear(&mix);
        assert!(natural.voices_s <= CLASH_FREE_S, "{natural:?}");
        assert!(clearer_switch(&mix, &a, &b, FOUR_MINUTES, &dj(), &ear).is_none());
    }

    #[test]
    fn a_singer_leaking_through_several_lines_is_not_a_single_short_overlap() {
        let a = finishing(229_000, 8_000);
        let mut mix = blank(TransitionKind::BeatMatched, 206_000, 0, 18_000, String::new());
        mix.in_fade_end_ms = 1_000;
        mix.out_fade_start_ms = 16_000;
        mix.out_unsung_from_ms = Some(207_000);
        let answer = |again: usize, ratio: f64| {
            let mut mix = mix.clone();
            mix.tempo_ratio = ratio;
            let mut parts = vec![30; 4 * Edge::LEVELS];
            let voice = &mut parts[3 * Edge::LEVELS..];
            voice.fill(180);
            voice[25..27].fill(40);
            voice[again] = 40;
            let head = Edge { levels: vec![22; Edge::LEVELS], parts, ..Edge::default() };
            let b = profiled(TrackAnalysis {
                lufs: a.lufs, vocal_start_ms: 5_000, vocal_end_ms: 12_000, head: Some(head), ..track(120.)
            }, band);
            let ear = ear::Ear::of(&a, &b).unwrap();
            let h = ear.hear(&mix);
            assert!((1.0..=CLASH_FREE_S).contains(&h.voices_s), "{h:?}");
            let s = AutoMixSettings { part_singers: true, ..dj() };
            let switch = clearer_switch(&mix, &a, &b, FOUR_MINUTES, &s, &ear);
            if let Some(expected) = &switch {
                // Trying separation can lead back to the intact recordings. The old
                // beat match must not supply a grade for the switch that replaced it.
                let mut found = Some(Found { loose: true, worth: 1.0, lands: true, ear: None });
                let chosen = closed(mix, &mut found, (&a, &b), (&a, &b), FOUR_MINUTES, &s);
                assert_eq!(&chosen, expected);
                assert!(found.is_none());
            }
            switch
        };
        assert!(answer(30, 1.1).is_none());
        assert!(answer(55, 1.0).is_none());
        assert!(answer(55, 1.1).is_some_and(|p| p.out_unsung_from_ms.is_none()));
    }

    /// A rest between two lines is known where somebody has listened to the singer alone.
    #[test]
    fn a_rest_between_two_lines_is_no_middle_of_a_line() {
        let step = |ms: i64| ((ms - (240_000 - Edge::LEVELS as i64 * Edge::LEVEL_MS)) / Edge::LEVEL_MS) as usize;
        let mut song = finishing(236_000, 0);
        let voice = |x: f64, song: &TrackAnalysis| moves::hush(song, x);
        assert_eq!(voice(230_000.0, &song), 0.0);
        let parts = &mut song.tail.as_mut().expect("a tail").parts;
        parts[3 * Edge::LEVELS + step(226_000)..3 * Edge::LEVELS + step(234_000)].fill(180);
        assert_eq!(voice(230_000.0, &song), 2_000.0);
        assert!((400.0..=1_000.0).contains(&voice(226_800.0, &song)), "{}", voice(226_800.0, &song));
        // By its last word alone, all of it is sung.
        song.tail = None;
        assert_eq!((voice(230_000.0, &song), voice(237_000.0, &song), voice(239_000.0, &song)), (0.0, 1_000.0, 2_000.0));
    }

    /// A song that stops on its last word has nothing left to cut off, and silence after it is only a hole.
    #[test]
    fn a_song_that_stops_on_its_last_word_is_followed_at_once() {
        let b = profiled(track(94.0), band);
        let last = profiled(track(128.0), band).outro_bars.iter().rev().nth(4).expect("bars").start_ms;
        let p = switched(&finishing(last, 0), &b);
        let hit = p.out_start_ms + p.in_delay_ms;
        assert!((last - 60..=last + 700).contains(&hit), "{} ms after the last word: {}", hit - last, p.reason);
        assert!(p.out_start_ms < last, "it starts while the song still plays: {p:?}");
    }

    /// The next beat may come after the file is over: what is planned of the song is what there is of it.
    #[test]
    fn a_switch_asks_for_no_more_of_a_song_than_its_file_has() {
        let b = profiled(track(94.0), band);
        for ends in [0, 90, 170, 260, 390] {
            let a = finishing(240_000 - ends, ends);
            let p = switched(&a, &b);
            assert!(p.out_start_ms as f64 + p.out_held_ms() <= 240_000.0 && p.out_fade_start_ms < p.out_fade_end_ms, "{ends}: {p:?}");
            let hit = p.out_start_ms + p.in_fade_start_ms.max(p.out_fade_start_ms);
            assert!(hit >= 240_000 - ends - 60, "{ends}: {} ms before its last word is over: {p:?}", 240_000 - ends - hit);
        }
    }

    /// A drop the analysis found is one to switch onto though the bars before it are loud, too.
    #[test]
    fn a_drop_out_of_a_loud_verse_may_be_switched_onto() {
        let a = profiled(track(128.0), band);
        let drop = 120 + (8.0 * 4.0 * 60_000.0 / 94.0f64).round() as i64;
        let verse = |db: f32| profiled(TrackAnalysis { drop_ms: drop, ..track(94.0) }, move |i| if i < 8 { crate::types::BarProfile { level_db: db, ..band(i) } } else { band(i) });
        let onto_it = |db: f32| moves::segues(&unmatched(&a, &verse(db), &dj())).iter().any(|m| (m.plan.in_start_ms - drop).abs() <= 60);
        assert!(onto_it(-2.0));
        assert!(!onto_it(-0.5), "no louder than before is no hit");
    }

    /// The bars an opening was measured in can start half a bar off the ones its drop is on. Then one of them lies half before
    /// the drop, and no millisecond may decide whether there is a drop.
    #[test]
    fn a_drop_inside_a_measured_bar_does_not_hang_on_a_millisecond() {
        let a = profiled(track(128.0), band);
        let bar = 4.0 * 60_000.0 / 94.0f64;
        let drop = 120 + (8.0 * bar).round() as i64;
        // Before the drop, over it and after it, the bar it falls in starting `late` ms past the middle of the song's own.
        let onto_it = |[before, over, after]: [f32; 3], late: i64| {
            let level = move |i| if i < 8 { before } else if i == 8 { over } else { after };
            let mut b = profiled(TrackAnalysis { drop_ms: drop, ..track(94.0) }, |i| crate::types::BarProfile { level_db: level(i), ..band(i) });
            b.intro_bars.iter_mut().for_each(|x| x.start_ms += late - (0.5 * bar).round() as i64);
            moves::segues(&unmatched(&a, &b, &dj())).iter().any(|m| (m.plan.in_start_ms - drop).abs() <= 60)
        };
        for late in -5..=5 {
            assert!(onto_it([-2.9, -0.8, -0.5], late), "{late} ms");
            assert!(!onto_it([-0.9, -0.8, -0.5], late), "no louder than before, {late} ms");
            assert!(!onto_it([-3.2, 0.0, -3.2], late), "one loud bar is no drop, {late} ms");
        }
    }

    /// F073's kind of opening: the band comes in just under its full level a bar before the one it fills out in, and the bars it
    /// was measured in start half a bar off its own. That mark is only the start of such a bar. Weighed by length like a drop,
    /// the quiet bar before it makes a hit of a place a bar and a half after the band came in.
    #[test]
    fn only_the_drop_weighs_a_measured_bar_on_both_sides() {
        let a = profiled(track(128.0), band);
        let bar = 4.0 * 60_000.0 / 94.0f64;
        let at = 120 + (11.0 * bar).round() as i64;
        let into = |drop_ms: i64, early: i64| {
            let level = |i| match i { ..9 => -7.0, 9 => -2.1, _ => 0.0 };
            let mut b = profiled(TrackAnalysis { drop_ms, intro_end_ms: 0, ..track(94.0) }, |i| BarProfile { level_db: level(i), ..band(i) });
            b.intro_bars.iter_mut().for_each(|x| x.start_ms += (0.5 * bar).round() as i64 - early);
            assert_eq!(fills_out(&b), Some(b.intro_bars[10].start_ms as f64));
            moves::segues(&unmatched(&a, &b, &dj())).iter().any(|m| m.plan.reason.contains("on its hit") && (m.plan.in_start_ms - at).abs() <= 60)
        };
        for early in 2..=6 {
            assert!(!into(0, early), "{early} ms");
            assert!(into(at, early), "the same rise at a drop is one, {early} ms");
        }
    }

    const RUN_UP_DROP: i64 = 20_120;

    /// A song whose bars before its drop last `bar` ms, while the tempo of its grid says 2,000.
    fn drifting_to_its_drop(bar: i64) -> TrackAnalysis {
        let (n, drop) = (Edge::LEVELS, RUN_UP_DROP);
        let mut head = Edge { levels: vec![26; n], parts: vec![180; 4 * n], ..Edge::default() };
        head.parts[2 * n..3 * n].fill(26);
        head.parts[100..n].fill(26);
        let beats = (-39..=40).map(|i: i64| crate::types::Beat { at_ms: drop + i * bar / 4, downbeat: i % 4 == 0, sure: true }).collect();
        profiled(TrackAnalysis { head: Some(head), drop_ms: drop, intro_end_ms: drop, intro_beats: beats, ..track(120.0) },
            |i| if i < 10 { held_back(i) } else { band(i) })
    }

    fn longest_run_up(b: &TrackAnalysis) -> TransitionPlan {
        moves::segues(&unmatched(&profiled(track(95.0), band), b, &dj())).into_iter().map(|m| m.plan)
            .filter(|p| p.reason.contains("on its hit")).min_by_key(|p| p.in_start_ms).expect("a run-up to the drop")
    }

    /// A band that drifts is not where one tempo counts it to be four bars before its drop. Where the count is a beat out the
    /// bar starts it was measured to have say where to come in, and the drop still lands where it did.
    #[test]
    fn a_run_up_to_the_drop_starts_on_a_bar_of_the_song() {
        let (song, longest, drop) = (drifting_to_its_drop, longest_run_up, RUN_UP_DROP);
        let (counted, slips) = (longest(&song(2_000)), song(2_070));
        assert_eq!(counted.in_start_ms, drop - 8_000);
        let p = longest(&slips);
        assert_eq!(p.in_start_ms, drop - 4 * 2_070, "{p:?}");
        assert_eq!(hits_at(&p, drop), hits_at(&counted, drop), "the drop keeps its place");
        // Nearest the right bar all the same: nothing to correct.
        assert_eq!(longest(&song(2_040)).in_start_ms, drop - 8_000);
        // Not by guesswork: with a bar start missing on the way, or unsure where it would come in, and for no other hit.
        let spoiled = |f: fn(&mut TrackAnalysis)| { let mut b = slips.clone(); f(&mut b); longest(&b).in_start_ms };
        assert_eq!(spoiled(|b| { let i = b.intro_beats.iter().rposition(|x| x.downbeat && x.at_ms < 16_000).unwrap(); b.intro_beats[i].downbeat = false; }), drop - 8_000);
        assert_eq!(spoiled(|b| { let i = b.intro_beats.iter().position(|x| x.at_ms == 11_840).unwrap(); b.intro_beats[i].sure = false; }), drop - 8_000);
        assert_eq!(spoiled(|b| b.drop_ms = 0), drop - 8_000);
    }

    /// The bars are counted back from the one the drop starts. Where that one is a guess, so is every bar start before it.
    #[test]
    fn a_run_up_is_not_corrected_from_an_unsure_drop() {
        let (mut b, drop) = (drifting_to_its_drop(2_070), RUN_UP_DROP);
        assert_eq!(longest_run_up(&b).in_start_ms, drop - 4 * 2_070);
        b.intro_beats.iter_mut().find(|x| x.at_ms == drop).unwrap().sure = false;
        assert_eq!(longest_run_up(&b).in_start_ms, drop - 8_000);
    }

    /// A tracker that hears two beats to a bar where there are four changes nothing in how two songs are mixed.
    #[test]
    fn a_song_counted_in_twos_is_finished_like_one_in_fours() {
        let parts = || Some(Edge { levels: vec![22; Edge::LEVELS], parts: vec![30; 4 * Edge::LEVELS], ..Edge::default() });
        let a = profiled(TrackAnalysis { tail: parts(), lufs: -11.0, ..track(120.0) }, band);
        let b = profiled(TrackAnalysis { head: parts(), lufs: -11.0, ..track(122.0) }, band);
        let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: true, line: None, over: None };
        let mixed = |a: &TrackAnalysis| matched_pair((a, &b), room, &dj(), "", false, (a, &b), false).expect("they share a beat").finished(a, &b, room, &dj());
        assert_eq!(mixed(&TrackAnalysis { beats_per_bar: 2, ..a.clone() }), mixed(&a));
    }

    /// 2.4 s of next to nothing before a song's first loud beat are heard under the old song, not after it.
    #[test]
    fn a_switch_plays_a_silent_lead_in_under_the_old_song() {
        let a = profiled(track(128.0), band);
        let mut head = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        head.levels[..12].fill(110);
        let b = profiled(TrackAnalysis { lufs: -11.0, intro_end_ms: 0, mixramp_start_ms: 2_400, ..track(94.0) }, band);
        let p = switched(&a, &TrackAnalysis { head: Some(head.clone()), ..b.clone() });
        let up = p.in_start_ms + p.bass_swap.map_or(0, |s| s.at_ms + s.len_ms) - p.in_delay_ms;
        assert!((2_200..=2_700).contains(&up), "its first beat is where the old song leaves: {up} {p:?}");
        head.levels.fill(22);
        let p = switched(&a, &TrackAnalysis { head: Some(head), mixramp_start_ms: 400, ..b });
        assert!(p.in_start_ms < 700 && p.bass_swap.is_none(), "{p:?}");
    }

    #[test]
    fn a_dj_leaves_a_song_as_it_starts_to_fade() {
        // Full until 225 s, then down 2.5 dB a second, singing its chorus on.
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        tail.levels[225..].iter_mut().enumerate().for_each(|(i, l)| *l = 22 + i as u8);
        let a = TrackAnalysis { tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500, vocal_start_ms: 10_000, vocal_end_ms: 238_000, ..track(120.0) };
        let (from, gone) = bridge::fades_from(&a, MixStyle::Dj).unwrap();
        assert!((226_000..=228_000).contains(&from) && gone > from + 2_000, "{from} {gone}");
        assert_eq!(bridge::fades_from(&a, MixStyle::ShortBlend).unwrap(), (gone, gone));
        // Timed words over a last chord are waited for.
        let mut chord = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
        chord.levels[270..].fill(70);
        let a = TrackAnalysis { tail: Some(chord), vocals: vec![crate::types::VocalSpan { start_ms: 236_000, end_ms: 237_000 }], ..a };
        assert_eq!(bridge::fades_from(&a, MixStyle::Dj), None);
        assert!(bridge::fades_from(&TrackAnalysis { vocals: Vec::new(), ..a.clone() }, MixStyle::Dj).is_some());
        // Someone humming on for 13 seconds after the band has gone is mixed over, not a last verse for half a minute,
        // nor one nearly as loud as the song.
        let hums = |from: usize, level: u8| {
            let mut tail = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
            tail.levels[from..].fill(level);
            bridge::fades_from(&TrackAnalysis { tail: Some(tail), vocals: Vec::new(), ..a.clone() }, MixStyle::Dj)
        };
        assert!(hums(236, 42).is_some_and(|(from, _)| (225_000..=228_000).contains(&from)), "{:?}", hums(236, 42));
        assert_eq!((hums(150, 42), hums(236, 32)), (None, None));
    }

    #[test]
    fn a_last_line_over_a_drum_stop_is_not_a_recorded_fade() {
        let mut tail = Edge { levels: vec![22; Edge::LEVELS], parts: vec![180; 4 * Edge::LEVELS], ..Edge::default() };
        tail.levels[240..].fill(42);
        let line = 3 * Edge::LEVELS + 245..3 * Edge::LEVELS + 260;
        tail.parts[line.clone()].fill(42);
        let mut a = TrackAnalysis {
            tail: Some(tail), lufs: -11.0, silence_end_ms: 238_500,
            vocal_start_ms: 10_000, vocal_end_ms: 232_000, ..track(120.0)
        };
        assert_eq!(bridge::fades_from(&a, MixStyle::Dj), None);
        a.tail.as_mut().unwrap().parts[line].fill(68);
        assert!(bridge::fades_from(&a, MixStyle::Dj).is_some());
    }

    #[test]
    fn a_quiet_opening_is_lifted_after_a_loud_song_and_let_go_before_it_fills_out() {
        let levels = |quiet: usize| {
            let mut head = Edge { levels: vec![22; Edge::LEVELS], ..Edge::default() };
            head.levels[..quiet].fill(46);
            Some(head)
        };
        let a = TrackAnalysis { tail: levels(0), lufs: -11.0, ..track(120.0) };
        let b = |quiet: usize| TrackAnalysis { head: levels(quiet), lufs: -11.0, ..track(90.0) };
        // Twelve dB under the last song for 30 s: five of them made up for, all given back by then.
        let mut p = plan(Some(&a), Some(&b(150)), 240_000, 240_000, &dj_apart());
        p.fader_ride = None;
        p.opening = None;
        bridge::lift(&mut p, &a, &b(150), MixStyle::ShortBlend);
        let ride = p.fader_ride.expect(&p.reason);
        let song = |wall: i64| p.in_start_ms + p.in_song_ms(p.duration_ms as f64) as i64 + wall - p.duration_ms;
        assert!(!ride.outgoing && (4.0..=5.0).contains(&ride.db) && song(ride.window.end_ms) <= 30_000, "{ride:?}");
        // The same mix without a quiet opening needs no lift of its own.
        p.fader_ride = None;
        bridge::lift(&mut p, &a, &b(0), MixStyle::ShortBlend);
        assert_eq!(p.fader_ride, None);
    }

    #[test]
    fn riding_one_deck_to_a_nearby_tempo_needs_no_instrumental_intro() {
        let a = profiled(track(119.0), band);
        let b = TrackAnalysis { vocal_start_ms: 8_060, vocal_end_ms: 194_000, ..profiled(track(128.0), band) };
        let s = AutoMixSettings { max_transition_s: 9.0, ..dj() };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
        assert!(p.out_glide.is_some_and(|g| g.to > 1.04), "{}", p.reason);
        assert_eq!(p.tempo_ratio, 1.0);
        assert!(p.in_start_ms < b.vocal_start_ms);
    }

    #[test]
    fn a_long_instrumental_opening_can_catch_a_slower_groove_before_the_first_line() {
        let drums = || Edge {
            levels: vec![20; Edge::LEVELS],
            parts: [20, 32, 44, 160].into_iter().flat_map(|x| std::iter::repeat_n(x, Edge::LEVELS)).collect(),
            ..Edge::default()
        };
        let a = TrackAnalysis { tail: Some(drums()), ..profiled(track(118.0), band) };
        let b = TrackAnalysis {
            head: Some(drums()), vocal_start_ms: 58_000, vocal_end_ms: 180_000,
            ..profiled(track(140.0), band)
        };
        let play = |a, b, s: &AutoMixSettings| plan(Some(a), Some(b), 240_000, 240_000, s);
        let p = play(&a, &b, &dj());
        assert!(p.kind.beat_matched(), "{}", p.reason);
        let glide = p.out_glide.expect(&p.reason);
        assert!(glide.to > 1.04 && glide.to <= 1.06 && glide.window.end_ms <= p.in_heard_ms());
        assert!(p.out_heard_ms(glide.window.end_ms as f64) >= 2.0 * bar_ms(&a) - 1.0);
        assert!((118.0 * glide.to - 140.0 * p.tempo_ratio).abs() < 0.01);
        assert!(p.in_start_ms as f64 + p.in_song_ms(p.out_fade_end_ms as f64) < b.vocal_start_ms as f64);
        let early = TrackAnalysis { vocal_start_ms: 1_000, ..b.clone() };
        let mut unlisted = b.clone();
        unlisted.head.as_mut().unwrap().parts[3 * Edge::LEVELS..][5..15].fill(22);
        let mut sung = a.clone();
        sung.tail.as_mut().unwrap().parts[3 * Edge::LEVELS..].fill(22);
        let tighter = AutoMixSettings { max_tempo_change_pct: 6.0, ..dj() };
        for p in [play(&a, &early, &dj()), play(&a, &unlisted, &dj()), play(&sung, &b, &dj()), play(&a, &b, &tighter)] {
            assert!(!p.kind.beat_matched(), "{}", p.reason);
        }
    }

    #[test]
    fn a_dj_hardly_moves_the_song_that_plays_to_share_a_beat() {
        let bar = |bpm: f64| 240_000.0 / bpm;
        let b = quiet_opening(8);
        for bpm in [115.0, 138.0, 142.0, 145.0] {
            let a = track(bpm);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(p.kind.beat_matched(), "{bpm}: {}", p.reason);
            let to = p.out_glide.map_or(1.0, |g| g.to);
            assert!((1.0 - OLD_SLOWER - 1e-9..=1.0 + OLD_FASTER + 1e-9).contains(&to) && (p.tempo_ratio - 1.0).abs() <= NEXT_LIMIT + 1e-6, "{bpm}: {p:?}");
            if let Some(glide) = p.out_glide {
                assert!((glide.window.end_ms - glide.window.start_ms) as f64 >= (to - 1.0).abs() * 100.0 / DJ_RIDE_PCT[3] * 0.8 * bar(bpm), "over bars, not at once: {p:?}");
            }
            assert!((p.in_ratio_at((p.duration_ms + p.tempo_ramp_ms) as f64) - 1.0).abs() < 1e-6, "back at its own tempo");
        }
        // Further apart nobody is dragged along: each song stays at its own tempo.
        for bpm in [88.0, 95.0, 170.0] {
            let p = plan(Some(&track(bpm)), Some(&b), 240_000, 240_000, &dj());
            assert!(!p.kind.beat_matched() && p.out_glide.is_none() && p.tempo_ratio == 1.0, "{bpm}: {}", p.reason);
        }
    }

    #[test]
    fn a_song_cut_on_its_first_beat_still_mixes() {
        let a = track(128.0);
        // Its first beat a few milliseconds before the file, as its grid counts it.
        let b = TrackAnalysis { beat_offset_ms: -12.0, intro_beat_offset_ms: -12.0, silence_start_ms: 0, ..quiet_opening(8) };
        let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.in_start_ms == 0, "{}: {}", p.in_start_ms, p.reason);
    }

    #[test]
    fn an_opening_fills_out_where_it_rises_for_bars() {
        let b = quiet_opening(12);
        assert_eq!(fills_out(&b), Some(b.intro_bars[12].start_ms as f64));
        // One quiet bar in a full opening is a break.
        let mut full = quiet_opening(0);
        full.intro_bars[16].level_db = -8.0;
        assert_eq!(fills_out(&full), None);
    }

    #[test]
    fn duple_mixes_use_the_meter_at_the_transition() {
        let intro = TrackAnalysis { intro_beats_per_bar: 2, ..track(120.0) };
        let outro = TrackAnalysis { beats_per_bar: 2, ..track(120.0) };
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            plan(Some(a), Some(b), 240_000, 240_000, &AutoMixSettings::default())
        };
        let p = mix(&outro, &intro);
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert_eq!((p.out_start_ms - 120).rem_euclid(1000), 0);
        assert_eq!(p.duration_ms % 1000, 0);
        // Against a song in four, two bars of two count as one: the mix two songs in four get.
        let laid = |p: &TransitionPlan| (p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms);
        let fours = mix(&track(120.0), &track(120.0));
        assert_eq!(fours.kind, TransitionKind::BeatMatched, "{}", fours.reason);
        for (a, b) in [(&outro, &track(120.0)), (&track(120.0), &intro)] {
            assert_eq!(laid(&mix(a, b)), laid(&fours));
        }
        let waltz = TrackAnalysis { beats_per_bar: 3, ..track(120.0) };
        assert!(mix(&outro, &waltz).reason.contains("metres differ"));
        let corrupt = TrackAnalysis { intro_beats_per_bar: i32::MAX, ..outro.clone() };
        assert_eq!(mix(&outro, &corrupt).kind, TransitionKind::BeatMatched);
    }

    #[test]
    fn waltz_mixes_in_threes_only() {
        let waltz = |bpm| TrackAnalysis { beats_per_bar: 3, ..track(bpm) };
        let p = plan(Some(&waltz(150.0)), Some(&waltz(150.0)), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        let bar = 3.0 * 60_000.0 / 150.0;
        let bars = p.duration_ms as f64 / bar;
        assert!((bars - bars.round()).abs() < 0.01, "{} ms is not whole bars of three", p.duration_ms);
        let n = (p.out_start_ms as f64 - 120.0) / (60_000.0 / 150.0);
        assert!((n - n.round()).abs() < 0.01 && (n.round() as i64).rem_euclid(3) == 0, "{}", p.out_start_ms);

        let p = plan(Some(&waltz(150.0)), Some(&track(150.0)), 240_000, 240_000, &AutoMixSettings::default());
        assert_ne!(p.kind, TransitionKind::BeatMatched, "{}", p.reason);
        assert!(p.reason.contains("metres differ"), "{}", p.reason);
        // A row without a metre reads as 4/4.
        let p = plan(Some(&TrackAnalysis { beats_per_bar: 0, ..track(128.0) }), Some(&track(128.0)), 240_000, 240_000, &AutoMixSettings::default());
        assert_eq!(p.kind, TransitionKind::BeatMatched);
    }

    #[test]
    fn switches_turn_effects_off() {
        let s = AutoMixSettings { bass_swap: false, filter_effects: false, ..Default::default() };
        let p = plan(Some(&track(128.0)), Some(&track(128.0)), 240_000, 240_000, &s);
        assert_eq!(p.kind, TransitionKind::BeatMatched);
        assert_eq!((p.bass_swap, p.low_pass, p.tempo_ratio, p.tempo_ramp_ms), (None, None, 1.0, 0));
        let s = AutoMixSettings { bass_swap: false, ..Default::default() };
        let p = plan(Some(&track(128.0)), Some(&track(170.0)), 240_000, 240_000, &s);
        assert!(p.bass_swap.is_none() && p.in_high_pass.is_some(), "{p:?}");
    }

    #[test]
    fn a_next_song_that_follows_keeps_doing_so_until_the_old_one_is_on_its_way_out() {
        use crate::types::Rate;
        let mut p = blank(TransitionKind::BeatMatched, 0, 0, 20_000, String::new());
        (p.out_fade_start_ms, p.out_fade_end_ms) = (12_000, 20_000);
        let rate = |at_ms: f64, speed: f64| Rate { at_ms, speed };
        p.in_rates = vec![rate(0.0, 1.05), rate(8_000.0, 1.05), rate(12_000.0, 1.0)];
        p.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Voice, from_ms: 0, at_ms: 14_000, db: -60.0 });
        let mut later = p.clone();
        later.held_back.as_mut().unwrap().from_ms = 11_000;
        let first = later.in_song_ms(11_000.0);
        hold_tempo(&mut later);
        assert!((later.in_song_ms(later.held_back.unwrap().from_ms as f64) - first).abs() < 1.0, "the same first word waits");
        let bar = p.in_song_ms(14_000.0);
        hold_tempo(&mut p);
        assert!((p.in_song_ms(p.held_back.unwrap().at_ms as f64) - bar).abs() < 1.0, "the singer waiting comes in on the same bar");
        assert_eq!(p.in_rates, [rate(0.0, 1.05), rate(8_000.0, 1.05), rate(18_000.0, 1.05), rate(22_000.0, 1.0)]);
        // One that stays at its tempo, or goes back later than that already, is left as it is.
        for rates in [vec![rate(0.0, 1.05), rate(8_000.0, 1.05)], vec![rate(0.0, 1.05), rate(19_000.0, 1.05), rate(21_000.0, 1.0)], vec![]] {
            p.in_rates = rates.clone();
            hold_tempo(&mut p);
            assert_eq!(p.in_rates, rates);
        }
    }

    /// Both ends with every part listened for, a voice only over the given blocks.
    fn listened(sung: std::ops::Range<usize>) -> Option<Edge> {
        let mut edge = Edge { levels: vec![18; Edge::LEVELS], parts: vec![24; 4 * Edge::LEVELS], ..Edge::default() };
        let voice = &mut edge.parts[3 * Edge::LEVELS..];
        voice.fill(180);
        voice[sung].fill(24);
        Some(edge)
    }

    /// The grid of the last bars gives out, so the only mix on the beat is out of an earlier phrase. A breakdown there leads to
    /// the last chorus, and that is what the song has been building to.
    #[test]
    fn an_early_exit_never_costs_the_last_chorus() {
        let drop = 206_120;
        let bar = |i: usize| match i {
            10..=15 => BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change: if i == 10 { 1.0 } else { 0.0 }, ..band(i) },
            _ => BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) },
        };
        for sung in [false, true] {
            let mut a = profiled(TrackAnalysis { last_drop_ms: drop, outro_grid_from_ms: 100, outro_grid_to_ms: 202_000, ..track(120.0) }, bar);
            if sung {
                (a.vocal_start_ms, a.vocal_end_ms) = (10_000, 237_000);
                a.outro_bars[16..].iter_mut().for_each(|x| x.voice = 1.0);
            }
            for parts in [false, true] {
                let mut b = profiled(track(120.0), band);
                if parts { (a.tail, b.head) = (listened(if sung { 130..285 } else { 0..0 }), listened(0..0)); }
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
                assert!(p.out_start_ms + p.out_fade_start_ms >= drop + 4_000, "sung {sung}, parts {parts}: {p:?}");
                check_skip(&p, &a, &b, 240_000);
                // With no chorus to come, the same early mix is as good as it was.
                if !sung {
                    let p = plan(Some(&TrackAnalysis { last_drop_ms: 0, ..a.clone() }), Some(&b), 240_000, 240_000, &dj());
                    assert!(p.kind.beat_matched() && p.reason.contains("left a phrase sooner"), "{}", p.reason);
                }
            }
        }
    }

    /// The only mix on the beat is out of an earlier phrase, and someone sings after it. It may cost a word or a line, not a verse.
    #[test]
    fn an_early_exit_never_costs_a_verse() {
        let bar = |i: usize| match i {
            10..=15 => BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change: if i == 10 { 1.0 } else { 0.0 }, ..band(i) },
            _ => BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) },
        };
        for (blocks, early) in [(5, true), (30, true), (50, false), (150, false)] {
            let mut a = profiled(TrackAnalysis { outro_grid_from_ms: 100, outro_grid_to_ms: 202_000, ..track(120.0) }, bar);
            let mut b = profiled(track(120.0), band);
            (a.vocal_start_ms, a.vocal_end_ms) = (10_000, 180_000 + Edge::LEVEL_MS * (130 + blocks));
            (a.tail, b.head) = (listened(130..130 + blocks as usize), listened(0..0));
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert_eq!(p.reason.contains("left a phrase sooner"), early, "{blocks} sung: {}", p.reason);
            assert!(last_line::lost_s(&p, &a) <= SOONER_LOST_S, "{blocks} sung: {p:?}");
        }
    }

    #[test]
    fn a_short_song_is_not_left_halfway() {
        let bar = |i: usize| BarProfile { change: if i % 8 == 0 { 1.0 } else { 0.0 }, ..band(i) };
        for (duration, grid) in [(50_000, 20_000), (60_000, 30_000), (70_000, 48_000)] {
            let a = profiled(TrackAnalysis { duration_ms: duration, silence_end_ms: duration, mixramp_end_ms: duration - 1_000, outro_start_ms: duration - 12_000,
                outro_grid_from_ms: 1, outro_grid_to_ms: grid, ..track(120.0) }, bar);
            let p = plan(Some(&a), Some(&track(120.0)), duration, 240_000, &dj());
            let left = duration as f64 - p.out_start_ms as f64 - p.out_held_ms();
            assert!(left <= MAX_SKIP_MS as f64, "{left} ms of {duration} unheard: {p:?}");
        }
    }

    #[test]
    fn a_short_song_is_not_cued_into_its_ending() {
        let bar = 240_000.0 / 97.0;
        // Its drums come in 40 of 60 seconds in, and 25 of 50.
        for (duration, hit) in [(60_000, 16), (50_000, 10)] {
            let at = (120.0 + f64::from(hit) * bar) as i64;
            let mut b = TrackAnalysis { duration_ms: duration, silence_end_ms: duration, mixramp_end_ms: duration - 1_000, drop_ms: at, intro_end_ms: at, head: listened(0..0), ..track(97.0) };
            b.intro_bars = bars(120.0, bar, (duration as f64 / bar) as usize, |i| if i < hit as usize { BarProfile { level_db: -9.0, low_db: -20.0, pulse: 0.1, ..band(i) } } else { band(i) });
            let quiet = (at / Edge::LEVEL_MS) as usize;
            let head = b.head.as_mut().unwrap();
            head.levels[..quiet].fill(40);
            head.parts[..quiet].fill(180);
            let a = TrackAnalysis { tail: listened(0..0), ..profiled(track(120.0), band) };
            let p = plan(Some(&a), Some(&b), 240_000, duration, &dj());
            assert!(p.in_start_ms <= MAX_SKIP_MS, "{p:?}");
        }
    }

    /// A file can hold more silence than music. The mix takes its share of what is heard.
    #[test]
    fn silence_after_the_music_is_no_room_for_a_mix() {
        let (duration, end, at) = (70_000, 46_666, 32_120);
        let mut b = TrackAnalysis { duration_ms: duration, silence_end_ms: end, mixramp_end_ms: end - 1_000, drop_ms: at, intro_end_ms: at, ..track(120.0) };
        b.intro_bars = bars(120.0, 2_000.0, 23, |i| if i < 16 { held_back(i) } else { band(i) });
        let a = profiled(track(120.0), band);
        let p = plan(Some(&a), Some(&b), 240_000, duration, &dj());
        let alone = p.in_start_ms as f64 + p.in_song_ms(p.duration_ms as f64);
        assert!(p.duration_ms <= end / 3 && p.in_start_ms <= MAX_SKIP_MS && alone < 0.7 * end as f64, "alone from {alone}: {p:?}");
    }

    /// Off means off: an album in order runs on, whatever its last chorus does.
    #[test]
    fn protection_leaves_a_gapless_pair_alone() {
        let a = TrackAnalysis { last_drop_ms: 206_120, ..profiled(track(120.0), band) };
        let p = plan(Some(&a), Some(&track(120.0)), 240_000, 240_000, &AutoMixSettings { gapless: true, ..dj() });
        assert_eq!((p.kind, p.out_start_ms, p.in_start_ms, p.duration_ms), (TransitionKind::Gapless, 240_000, 0, 0));
    }

    /// A breakdown, then a last chorus of `chorus` bars whose beat gives out after two, both ends listened for. The next
    /// song is as fast, or a fifth slower with a quiet opening and a voice before its drop.
    fn chorus_without_a_beat(bpm: f64, chorus: usize, slower: bool) -> (TrackAnalysis, TrackAnalysis) {
        let first = 32 - chorus;
        let mut a = profiled(track(bpm), |i| {
            let change = if i == first || i + 4 == first || i % 8 == 0 { 1.0 } else { 0.0 };
            if i < first && i + 4 >= first { BarProfile { level_db: -8.0, low_db: -14.0, pulse: 0.4, change, ..band(i) } } else { BarProfile { change, ..band(i) } }
        });
        a.last_drop_ms = a.outro_bars[first].start_ms;
        (a.outro_grid_from_ms, a.outro_grid_to_ms) = (1, a.last_drop_ms + (480_000.0 / bpm) as i64);
        a.tail = listened(0..0);
        let mut b = profiled(track(if slower { 0.8 * bpm } else { bpm }), |i| if slower && i < 8 { held_back(i) } else { band(i) });
        b.head = listened(0..0);
        if slower {
            (b.drop_ms, b.intro_end_ms) = (b.intro_bars[8].start_ms, b.intro_bars[8].start_ms);
            (b.vocal_start_ms, b.vocal_end_ms) = (b.intro_bars[4].start_ms, 200_000);
            b.head = listened((b.vocal_start_ms / Edge::LEVEL_MS) as usize..Edge::LEVELS);
        }
        (a, b)
    }

    #[test]
    fn a_chorus_whose_beat_gives_out_is_played_before_a_natural_change() {
        for (bpm, chorus) in [(120.0, 8), (140.0, 10), (174.0, 8)] {
            let (a, b) = chorus_without_a_beat(bpm, chorus, false);
            let mut sung = a.clone();
            (sung.vocal_start_ms, sung.vocal_end_ms) = (10_000, a.last_drop_ms + 6_000);
            let block = |ms: i64| ((ms - 180_000) / Edge::LEVEL_MS) as usize;
            sung.tail = listened(block(a.last_drop_ms)..block(sung.vocal_end_ms));
            let s = dj();
            let on_beat = arrange(Some(&a), Some(&b), 240_000, 240_000, &s).0;
            assert!(on_beat.kind.beat_matched() && protection::covers_drop(&on_beat, &a, &b, 240_000), "{bpm}: {on_beat:?}");
            let later = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
            assert!(later.reason.contains("the beat gives out"), "{}", later.reason);
            // A last word lost, or a bare cut, is not worth it.
            let room = Room::new(Some(&a), Some(&b), 240_000, 240_000, &s);
            let waits = |p: &TransitionPlan, a: &TrackAnalysis| protection::worth_waiting(&on_beat, p, a, &b, room, &s);
            assert!(waits(&later, &a));
            assert!(!waits(&later, &TrackAnalysis { vocal_start_ms: 10_000, vocal_end_ms: 239_500, ..a.clone() }));
            assert!(!waits(&TransitionPlan { reverb: None, ..later }, &a));
            for a in [a, sung] {
                let p = plan(Some(&a), Some(&b), 240_000, 240_000, &s);
                assert!(!protection::covers_drop(&p, &a, &b, 240_000) && !p.kind.beat_matched(), "{bpm}: {p:?}");
                // At both songs' own speeds, the last word sung and the old song ringing on under the next.
                assert!(p.tempo_ratio == 1.0 && p.out_rates.is_empty() && p.in_rates.is_empty() && p.out_glide.is_none(), "{p:?}");
                assert!(sung_cut_s(&p, &a, s.style) == 0.0 && p.reverb.is_some() && p.duration_ms >= 5_000, "{p:?}");
                check_skip(&p, &a, &b, 240_000);
            }
        }
    }

    #[test]
    fn an_exit_made_sooner_stops_short_of_covering_the_last_drop() {
        for (bpm, chorus) in [(120.0, 8), (140.0, 10), (174.0, 8)] {
            let (a, b) = chorus_without_a_beat(bpm, chorus, true);
            let p = plan(Some(&a), Some(&b), 240_000, 240_000, &dj());
            assert!(!protection::covers_drop(&p, &a, &b, 240_000), "{bpm}: {p:?}");
            check_skip(&p, &a, &b, 240_000);
        }
    }

    #[test]
    fn only_a_measured_change_replaces_the_mix_on_the_beat() {
        // Nobody has listened to these: a clean change is a guess, and the shared beat is not.
        let (a, b) = chorus_without_a_beat(120.0, 8, false);
        let (plain_a, plain_b) = (TrackAnalysis { tail: None, ..a.clone() }, TrackAnalysis { head: None, ..b.clone() });
        assert!(plan(Some(&plain_a), Some(&plain_b), 240_000, 240_000, &dj()).kind.beat_matched());
        // The next song's drop on that very beat is a trade, and stays one.
        let mut hits = profiled(TrackAnalysis { drop_ms: 16_120, intro_end_ms: 16_120, ..b.clone() }, |i| if i < 8 { held_back(i) } else { band(i) });
        hits.head = b.head.clone();
        let p = plan(Some(&a), Some(&hits), 240_000, 240_000, &dj());
        assert!(p.kind.beat_matched() && p.reason.contains("double drop"), "{p:?}");
        // A plain crossfade and a gapless pair are not a DJ's to rearrange.
        let short = AutoMixSettings::default();
        assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &short), arrange(Some(&a), Some(&b), 240_000, 240_000, &short).0);
        assert_eq!(plan(Some(&a), Some(&b), 240_000, 240_000, &AutoMixSettings { gapless: true, ..dj() }).kind, TransitionKind::Gapless);
    }
}
