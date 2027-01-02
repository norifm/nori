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

// The planner in parts. Each sees the names of the others through here.
mod beat_match;
pub(super) use beat_match::*;
mod bends;
pub use bends::*;
mod exits;
pub(crate) use exits::*;
mod fades;
pub use fades::*;
mod finishing;
use finishing::*;
mod grids;
pub(crate) use grids::*;
pub use grids::MAX_MS;
mod keys;
pub(super) use keys::*;
mod singing;
use singing::*;
mod stretches;
pub(crate) use stretches::*;
mod switching;
use switching::*;
mod windows;
use windows::*;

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

pub(super) fn blank(kind: TransitionKind, out_start: i64, in_start: i64, duration: i64, reason: String) -> TransitionPlan {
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

pub fn plan(out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_duration_ms: i64, in_duration_ms: i64, s: &AutoMixSettings) -> TransitionPlan {
    plan_telling(out, inc, out_duration_ms, in_duration_ms, s, None)
}

/// Keep the same final clock for playback, the queue grade and the
/// separate performance check. Searching again can change the whole mix.
fn planned(
    out: Option<&TrackAnalysis>, inc: Option<&TrackAnalysis>, out_ms: i64, in_ms: i64, s: &AutoMixSettings, search: Search, told: Option<&mut Offers>,
) -> search::Selection {
    // Apply the same limits to the initial search, alternate grids and
    // repairs. A shorter window alone can still leave a long solo glide.
    let mut settings = s.clone();
    if s.style == MixStyle::Dj && !s.gapless && s.max_transition_s.is_finite()
        && usable(out, out_ms).zip(usable(inc, in_ms)).is_some_and(|(a, b)| moves::drums_against_voice(a, b)) {
        settings.max_transition_s = s.max_transition_s.min(moves::DRUMS_AND_VOICE_MS as f32 / 1000.0);
        settings.max_tempo_change_pct = 0.0;
    }
    let mut selection = search::planned(out, inc, out_ms, in_ms, &settings, search, told);
    if let Some((a, b)) = out.zip(inc).filter(|_| s.style == MixStyle::Dj) {
        let p = &mut selection.plan;
        if p.kind == TransitionKind::ReverbWash && p.reverb.is_none() {
            hold_switch_line(p, a, b, s);
        } else {
            finish_wash(p, a, b, out_ms, s);
        }
        if s.filter_effects { handoff::ease_riff(p, a, b); }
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
    let hushed = || a.zip(b).and_then(|(a, b)| bridge::across_stop(a, b, room, s).or_else(|| bridge::quiet_coda(a, b, room, s)));
    // A DJ mixes; two songs meeting in a quiet moment is what is left when nothing else can be made of them.
    if s.style == MixStyle::ShortBlend {
        if let Some(transition) = hushed() {
            return transition;
        }
    }
    let mut why_not = String::new();
    let short = a.zip(b).and_then(|(a, b)| pair_gate(a, b, out_dur));
    let mut locked = None;
    let mut poor: Option<Matched> = None;
    let mut line = None;
    let collect = beside.as_ref().is_some_and(|x| x.playback) && s.style == MixStyle::Dj && s.filter_effects;
    let mut second = Vec::new();
    let pairs = a.zip(b).zip(out.zip(inc));
    if let Some(((a, b), whole)) = pairs {
        if !s.beat_match {
            why_not = "beat matching off".into();
        } else if let Some(m) = (s.style == MixStyle::ShortBlend).then(|| other_stretches((a, None), (b, &other_grids(b, false, false)), room, s, short, by_beats, whole)).flatten() {
            *matched = Some(m.found(false));
            return m.plan;
        } else if !grid_ok(a) || !grid_ok(b) {
            why_not = format!(
                "no reliable beat grid (out {:.0} BPM conf {:.2} stab {:.2}, in {:.0} BPM conf {:.2} stab {:.2}; needs conf ≥ {:.1}, stab ≥ {:.1})",
                a.bpm, a.bpm_confidence, a.stability, b.bpm, b.bpm_confidence, b.stability,
                MIN_BPM_CONFIDENCE, MIN_STABILITY
            );
        } else {
            match matched_pair((a, b), room, s, short, by_beats, whole, collect) {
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
                Err(Miss::Rejected(why)) => why_not = why,
                Err(Miss::Behind) => why_not = "another mix is better".into(),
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
            other_stretches((a, passed), (b, &incs), loose, s, short, by_beats, whole).filter(|m| !m.short())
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
    let sung_both = short == Some(Short::Voices);
    let fade = s.beat_match.then(|| one_grid(a, b, room, s, short.is_some(), &why_not)).flatten().unwrap_or_else(|| mixramp(a, b, room, s, &why_not));
    let mut fade = shape_fade(fade, a, b, s, sung_both, max_len);
    // The mids dipped only where the two bodies would crowd each other: two voices, or timbres far apart.
    if matches!(short, Some(Short::Voices | Short::Timbre | Short::Keys { timbre: true })) {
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
    if s.style == MixStyle::Dj {
        candidates.extend(hushed().map(|plan| Move { plan, worth: moves::HUSHED_WORTH }));
    }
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

#[cfg(test)]
mod tests;
