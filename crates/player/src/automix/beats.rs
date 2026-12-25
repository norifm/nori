//! Each end records which grid it holds so a later scan can keep the
//! second pass's work with [`carry`]. Only the reader requires `neural-beats`.

use crate::types::{BarProfile, Beat, Edge, TrackAnalysis};

use super::plan::{MIN_BPM_CONFIDENCE, MIN_STABILITY};

/// Whether this build carries the model's runtime (the `neural-beats` feature).
pub const AVAILABLE: bool = cfg!(feature = "neural-beats");

/// The first pass measured this grid. The optional reader has yet to check it.
pub(crate) const GRID_CLASSICAL: i32 = 0;
/// The reader checked this end and kept the first pass's grid.
pub const GRID_CHECKED: i32 = 1;
/// The second pass supplied the grid.
pub const GRID_NEURAL: i32 = 2;

/// Covers the tempo curve and up to 16-bar phrases. Two runs of the rhythm model read 58 seconds.
pub(crate) const READ_MS: i64 = 58_000;
/// Fit a steady grid to the stretch closest to the transition.
pub(crate) const GRID_MS: i64 = 30_000;
/// Less music than this at an end is not worth a run.
const MIN_WINDOW_MS: i64 = 8_000;
/// How much of each end [`Ends`] keeps: the read plus room for a closing breakdown after it and trailing silence.
pub(crate) const ENDS_MS: i64 = 90_000;

/// One end of a song, where a mix happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixEnd {
    Intro,
    Outro,
}

/// One end's grid as the model found it, in track time.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EndGrid {
    pub bpm: f64,
    pub offset_ms: f64,
    pub confidence: f32,
    pub stability: f32,
    pub downbeat_phase: i32,
    pub beats_per_bar: i32,
    /// A second bar start the model points at nearly as often; see `settle_bar`.
    pub other_phase: Option<i32>,
    /// A beat in the middle of the window, ms: where it is compared with the classical grid.
    pub anchor_ms: f64,
    /// Where it holds, ms, when only over a run of the window.
    pub span_ms: Option<(i64, i64)>,
}

/// Whether the planner would beat-match on `g`: the same gate it applies to every grid.
pub fn confident(g: &EndGrid) -> bool {
    g.bpm > 0.0 && g.bpm.is_finite() && g.confidence >= MIN_BPM_CONFIDENCE && g.stability >= MIN_STABILITY
}

/// The classical grid at `end` of `row`: (bpm, first beat ms, downbeat phase, beats in a bar).
fn classical(row: &TrackAnalysis, end: MixEnd) -> (f64, f64, i32, i32) {
    let own = match end {
        MixEnd::Intro => row.intro_beats_per_bar,
        MixEnd::Outro => row.outro_beats_per_bar,
    };
    let meter = super::end_meter(row, own);
    match end {
        MixEnd::Intro => (row.intro_bpm, row.intro_beat_offset_ms, row.intro_downbeat_phase, meter),
        MixEnd::Outro => (row.outro_bpm, row.outro_beat_offset_ms, row.outro_downbeat_phase, meter),
    }
}

/// A grid with two candidate bar starts (the model marks every other beat where only drums play) takes the one the
/// classical grid agrees with at the same tempo and metre; `None` when it cannot tell.
pub(crate) fn settle_bar(row: &TrackAnalysis, end: MixEnd, g: EndGrid) -> Option<EndGrid> {
    let Some(other_phase) = g.other_phase else { return Some(g) };
    let (bpm, offset, phase, meter) = classical(row, end);
    if !(bpm > 0.0 && bpm.is_finite()) || (bpm / g.bpm - 1.0).abs() > 0.03 || meter != g.beats_per_bar {
        return None;
    }
    let m = meter as i64;
    // The classical downbeat nearest the middle of the window.
    let pc = 60_000.0 / bpm;
    let n = ((g.anchor_ms - offset) / pc).round() as i64;
    let n = n - (n - phase as i64).rem_euclid(m);
    let down = [n, n + m].map(|k| offset + k as f64 * pc).into_iter().min_by(|a, b| (a - g.anchor_ms).abs().total_cmp(&(b - g.anchor_ms).abs()))?;
    // Which of the two bar starts lands on it, within a quarter of a beat.
    let p = 60_000.0 / g.bpm;
    let lands = |ph: i32| {
        let k = ((down - g.offset_ms) / p).round() as i64;
        let k = k - (k - ph as i64).rem_euclid(m);
        [k, k + m].iter().any(|k| (g.offset_ms + *k as f64 * p - down).abs() < 0.25 * p)
    };
    match (lands(g.downbeat_phase), lands(other_phase)) {
        (true, false) => Some(EndGrid { other_phase: None, ..g }),
        (false, true) => Some(EndGrid { downbeat_phase: other_phase, other_phase: None, ..g }),
        _ => None,
    }
}

/// What the model reads at one end: its grid, when it fits one, and its beats, each on the attack heard.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EndRead {
    pub grid: Option<EndGrid>,
    pub beats: Vec<Beat>,
    pub parts: Parts,
    /// How surely someone sings; empty from a model that does not say.
    pub voice: Parts,
    /// How far the drums, the bass, the instruments and the singers are under the whole song, half dB, every
    /// [`EndRead::SHARE_MS`] from where `voice` starts.
    #[cfg_attr(feature = "serde", serde(default))]
    pub shares: Vec<[u8; 4]>,
}

/// How sure the model is of one thing, 0..1, read every [`Parts::STEP_MS`] from `from_ms`: that a new part of the song
/// begins, where a bar starts, or that someone sings.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Parts {
    pub from_ms: i64,
    pub sure: Vec<Option<f32>>,
}

impl Parts {
    pub const STEP_MS: i64 = 20;
    /// A bar's start can lie a frame or two beside the model's.
    const REACH: i64 = 2;

    /// Whether the thing holds in each frame read; None where nothing was.
    fn holds(&self) -> impl Iterator<Item = (i64, Option<bool>)> + '_ {
        self.sure.iter().enumerate().map(|(i, x)| (self.from_ms + i as i64 * Self::STEP_MS, x.map(|x| x > 0.5)))
    }

    /// The share of `[from, to)` ms the thing holds; None where less than most of it was read.
    fn share(&self, from: i64, to: i64) -> Option<f32> {
        let at = |ms: i64| ((ms - self.from_ms).max(0) / Self::STEP_MS) as usize;
        let read: Vec<bool> = self.sure.get(at(from)..at(to).min(self.sure.len()))?.iter().filter_map(|x| x.map(|x| x > 0.5)).collect();
        (from >= self.from_ms && read.len() as i64 * Self::STEP_MS * 10 >= (to - from) * 8).then(|| read.iter().filter(|x| **x).count() as f32 / read.len() as f32)
    }

    /// The surest reading around `ms`; None where nothing was read.
    fn at(&self, ms: i64) -> Option<f32> {
        let i = (ms - self.from_ms + Self::STEP_MS / 2).div_euclid(Self::STEP_MS);
        (i - Self::REACH..=i + Self::REACH).filter_map(|i| *self.sure.get(usize::try_from(i).ok()?)?).reduce(f32::max)
    }
}

impl EndRead {
    const SHARE_MS: i64 = 2 * Parts::STEP_MS;
    const SECOND: usize = (1_000 / Self::SHARE_MS) as usize;

    /// The level of each part at an end of a song whose own is `levels` every [`Edge::LEVEL_MS`] from `from_ms`.
    fn levels(&self, levels: &[u8], from_ms: i64) -> Vec<u8> {
        let Some(last) = self.shares.len().checked_sub(1) else { return Vec::new() };
        let row = |ms: i64| ((ms - self.voice.from_ms).max(0) / Self::SHARE_MS) as usize;
        (0..4).flat_map(|k| levels.iter().enumerate().map(move |(i, &level)| {
            let at = from_ms + i as i64 * Edge::LEVEL_MS;
            // A moment nobody has listened to is like the nearest second that was.
            let (from, to) = (row(at), row(at + Edge::LEVEL_MS));
            let near = match at + Edge::LEVEL_MS <= self.voice.from_ms {
                true => 0..Self::SECOND.min(last + 1),
                false if from > last => (last + 1).saturating_sub(Self::SECOND)..last + 1,
                false => from..to.clamp(from + 1, last + 1),
            };
            let near = &self.shares[near];
            let share = near.iter().map(|x| 10f32.powf(-0.05 * f32::from(x[k]))).sum::<f32>() / near.len() as f32;
            (f32::from(level) - 20.0 * share.log10()).round().min(255.0) as u8
        })).collect()
    }

    /// The bar near `ms` where a part most surely begins; None without one.
    fn part_near(&self, ms: i64) -> Option<i64> {
        self.beats.iter()
            .filter(|b| b.downbeat && (b.at_ms - ms).abs() <= CUE_REACH_MS)
            .filter_map(|b| Some((self.parts.at(b.at_ms)?, b.at_ms)))
            .filter(|(sure, _)| *sure >= PART_SURE)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, at)| at)
    }
}

/// How far a cue moves to a part, and how sure that one has to be: the limit that finds the most parts people marked.
const CUE_REACH_MS: i64 = 9_000;
const PART_SURE: f32 = 0.3;

/// The fewest beats of the model's that replace an end's.
const MIN_MODEL_BEATS: usize = 8;

// An end is cut out of the original stream. Its local onset window
// can put the same kick a few milliseconds later than the full scan.
const SAME_ATTACK_MS: i64 = (super::REFINE_REACH_S * 1_000.) as i64;

fn attack(beats: &[Beat], time: i64) -> Option<&Beat> {
    let i = beats.partition_point(|b| b.at_ms < time.saturating_sub(SAME_ATTACK_MS));
    beats.get(i).filter(|b| b.at_ms.abs_diff(time) <= SAME_ATTACK_MS as u64)
}

// A faster pulse can run between the accents for a whole phrase. Keep
// four clear bar starts if the new reading misses all four and cannot
// anchor a single bar to an attack of its own.
fn misses_phrase(end: MixEnd, before: &[Beat], after: &[Beat]) -> bool {
    fn bars(beats: &[Beat], end: MixEnd) -> impl Iterator<Item = Beat> + '_ {
        (0..beats.len())
            .map(move |i| beats[if end == MixEnd::Intro { i } else { beats.len() - 1 - i }])
            .filter(|b| b.downbeat)
            .take(4)
    }
    bars(before, end).filter(|b| b.sure && attack(after, b.at_ms).is_none()).count() == 4
        && !bars(after, end).any(|b| b.sure)
}

// Keep the existing clock if the same bars would lock at both ends
// of the mix window. A steady tempo alone can't establish this.
fn same_clock(row: &TrackAnalysis, end: MixEnd, grid: EndGrid) -> bool {
    let (bpm, at, phase, meter) = classical(row, end);
    let (confidence, stability, from, to, edge, direction) = match end {
        MixEnd::Intro => (row.intro_bpm_confidence, row.intro_stability, row.intro_grid_from_ms, row.intro_grid_to_ms, row.silence_start_ms, 1.),
        MixEnd::Outro => (row.outro_bpm_confidence, row.outro_stability, row.outro_grid_from_ms, row.outro_grid_to_ms, row.silence_end_ms, -1.),
    };
    if !(bpm > 0. && bpm.is_finite() && confidence >= MIN_BPM_CONFIDENCE && stability >= MIN_STABILITY)
        || meter != grid.beats_per_bar || grid.span_ms.is_some() || from != 0 || to != 0 {
        return false;
    }
    let period = 60_000. / bpm;
    let other = 60_000. / grid.bpm;
    let nearest = |time: f64, start: f64, beat: f64| {
        let bar = beat * meter as f64;
        start + ((time - start) / bar).round() * bar
    };
    let anchor = nearest(edge as f64, at + phase as f64 * period, period);
    let start = nearest(anchor, grid.offset_ms + grid.downbeat_phase as f64 * other, other);
    let drift = direction * GRID_MS as f64 * (other - period) / period;
    let tolerance = super::REFINE_SPREAD_S * 1_000.;
    (start - anchor).abs() <= tolerance && (start - anchor + drift).abs() <= tolerance
}

// A window ending at the breakdown has no evidence about the coda.
// Keep the measured continuation only if the pulse actually carries on.
fn retain_coda(row: &TrackAnalysis, beats: &mut Vec<Beat>) {
    let Some((_, end)) = window(row, MixEnd::Outro, (0, row.silence_end_ms)) else { return };
    if end >= row.silence_end_ms {
        return;
    }
    let Some(last) = beats.last() else { return };
    let start = (end - SAME_ATTACK_MS).max(last.at_ms.saturating_add(super::SHORTEST_BEAT_MS));
    let before = &row.outro_beats;
    let rest = &before[before.partition_point(|b| b.at_ms < start)..];
    if rest.first().is_some_and(|b| b.at_ms.saturating_sub(last.at_ms) <= super::LONGEST_BEAT_MS)
        && rest.iter().take(MIN_MODEL_BEATS).filter(|b| b.sure).count() >= 3 {
        beats.extend_from_slice(rest);
    }
}

/// Where someone sings at one end of `row`, as the model hears it: the singing's start or end, and each bar's share. The
/// measured one takes guitars and synths for voices.
fn hear_voice(row: &mut TrackAnalysis, end: MixEnd, voice: &Parts) {
    let holds: Vec<(i64, bool)> = voice.holds().filter_map(|(at, x)| Some((at, x?))).collect();
    let Some((&(from, _), &(to, _))) = holds.first().zip(holds.last()) else { return };
    // The seconds that are mostly sung: a stray frame is no singer.
    let per_second = (1_000 / Parts::STEP_MS) as usize;
    let mostly = |w: &[(i64, bool)]| 2 * w.iter().filter(|x| x.1).count() >= per_second;
    let sung = holds.windows(per_second).position(mostly).zip(holds.windows(per_second).rposition(mostly));
    let heard = sung.and_then(|(i, j)| Some((holds[i..].iter().find(|x| x.1)?.0, holds[..j + per_second].iter().rfind(|x| x.1)?.0 + Parts::STEP_MS)));
    let sings = row.vocal_end_ms > 0;
    match (end, heard) {
        (MixEnd::Intro, Some((start, stop))) => {
            row.vocal_start_ms = start;
            row.vocal_end_ms = row.vocal_end_ms.max(stop);
        }
        (MixEnd::Outro, Some((start, stop))) => {
            row.vocal_start_ms = if sings { row.vocal_start_ms.min(start) } else { start };
            row.vocal_end_ms = stop;
        }
        // Nobody in what was read: after the opening, or before the ending.
        (MixEnd::Intro, None) if sings && row.vocal_start_ms < to => {
            row.vocal_start_ms = to;
            if row.vocal_end_ms <= to {
                (row.vocal_start_ms, row.vocal_end_ms) = (0, 0);
            }
        }
        (MixEnd::Outro, None) if sings && row.vocal_end_ms > from => {
            row.vocal_end_ms = from;
            if row.vocal_start_ms >= from {
                (row.vocal_start_ms, row.vocal_end_ms) = (0, 0);
            }
        }
        _ => {}
    }
    let bars = match end {
        MixEnd::Intro => &mut row.intro_bars,
        MixEnd::Outro => &mut row.outro_bars,
    };
    for i in 0..bars.len() {
        let start = bars[i].start_ms;
        let len = bars.get(i + 1).map_or_else(|| if i > 0 { start - bars[i - 1].start_ms } else { 0 }, |next| next.start_ms - start);
        if let Some(share) = voice.share(start, start + len).filter(|_| len > 0) {
            bars[i].voice = share;
        }
    }
}

/// Bars counted in two joined into the bars of four the model hears, from its downbeats. A lone half at either side
/// stays as it is.
fn join_halves(bars: &mut Vec<BarProfile>, beats: &[Beat]) {
    let downs: Vec<usize> = beats.iter().enumerate().filter(|(_, b)| b.downbeat).map(|(i, _)| i).collect();
    let fours = downs.windows(2).filter(|w| w[1] - w[0] == 4).count();
    if bars.len() < 4 || downs.len() < 4 || 10 * fours < 7 * (downs.len() - 1) {
        return;
    }
    let half = (bars[bars.len() - 1].start_ms - bars[0].start_ms) as f64 / (bars.len() - 1) as f64;
    let four = (beats[downs[downs.len() - 1]].at_ms - beats[downs[0]].at_ms) as f64 / (downs.len() - 1) as f64;
    if !(1.8..=2.2).contains(&(four / half)) {
        return;
    }
    let near = |bar: &BarProfile| downs.iter().any(|&i| (beats[i].at_ms - bar.start_ms).abs() as f64 <= 0.25 * half);
    let on = |odd: usize| bars.iter().skip(odd).step_by(2).filter(|b| near(b)).count();
    let odd = usize::from(on(1) > on(0));
    let mean = |a: f32, b: f32| 0.5 * (a + b);
    let level = |a: f32, b: f32| 10.0 * mean(10f32.powf(a / 10.0), 10f32.powf(b / 10.0)).log10();
    let joined = bars[odd..].chunks(2).map(|pair| match pair {
        [a, b] => BarProfile {
            start_ms: a.start_ms,
            level_db: level(a.level_db, b.level_db),
            low_db: level(a.low_db, b.low_db),
            pulse: mean(a.pulse, b.pulse),
            voice: mean(a.voice, b.voice),
            change: a.change,
            repeat1: None,
            repeat4: a.repeat8.zip(b.repeat8).map(|(a, b)| mean(a, b)),
            repeat8: None,
        },
        half => half[0],
    });
    *bars = bars[..odd].iter().copied().chain(joined).collect();
}

/// Update one end after the optional read. Keep reliable attacks and bar alignment
/// from the full scan when the cut agrees. Mark the end checked even without a
/// usable grid. Returns whether the new grid was adopted.
pub fn merge(row: &mut TrackAnalysis, end: MixEnd, read: &EndRead) -> bool {
    let partial = row.silence_end_ms.saturating_sub(row.silence_start_ms) > READ_MS;
    if row.beats_per_bar == 2 {
        join_halves(match end {
            MixEnd::Intro => &mut row.intro_bars,
            MixEnd::Outro => &mut row.outro_bars,
        }, &read.beats);
    }
    hear_voice(row, end, &read.voice);
    let duration = row.duration_ms;
    let edge = match end {
        MixEnd::Intro => row.head.as_mut().map(|e| (e, 0)),
        MixEnd::Outro => row.tail.as_mut().map(|e| { let from = (duration - e.levels.len() as i64 * Edge::LEVEL_MS).max(0); (e, from) }),
    };
    if let Some((edge, from)) = edge {
        edge.parts = read.levels(&edge.levels, from);
    }
    // The model hears where parts begin far better than the change in the sound tells.
    let bars = match end {
        MixEnd::Intro => &mut row.intro_bars,
        MixEnd::Outro => &mut row.outro_bars,
    };
    for bar in bars {
        bar.change = read.parts.at(bar.start_ms).unwrap_or(bar.change);
    }
    // The cues found from the sound alone are often a bar or two beside the part they mean.
    let cues = match end {
        MixEnd::Intro => [&mut row.intro_end_ms, &mut row.drop_ms],
        MixEnd::Outro => [&mut row.outro_start_ms, &mut row.last_drop_ms],
    };
    for cue in cues.into_iter().filter(|c| **c > 0) {
        *cue = read.part_near(*cue).unwrap_or(*cue);
    }
    let before = match end {
        MixEnd::Intro => &row.intro_beats,
        MixEnd::Outro => &row.outro_beats,
    };
    let enough = read.beats.len() >= MIN_MODEL_BEATS;
    let miss = partial && enough && misses_phrase(end, before, &read.beats);
    let adopted = read.grid.filter(confident).and_then(|g| settle_bar(row, end, g))
        .filter(|g| !(miss || partial && same_clock(row, end, *g)));
    if enough && !miss {
        let mut beats = read.beats.clone();
        if partial {
            for b in &mut beats {
                // A window can change the local threshold for a clear attack.
                // Keep the full measurement within half a 50 Hz frame, but let
                // a distinct attack correct the old timing.
                if let Some(first) = attack(before, b.at_ms).filter(|a| !b.sure || a.at_ms.abs_diff(b.at_ms) <= 10) {
                    (b.at_ms, b.sure) = (first.at_ms, first.sure);
                }
            }
        }
        match end {
            MixEnd::Intro => row.intro_beats = beats,
            MixEnd::Outro => {
                retain_coda(row, &mut beats);
                row.outro_beats = beats;
            }
        }
    }
    match (end, adopted) {
        (MixEnd::Intro, Some(g)) => {
            (row.intro_bpm, row.intro_bpm_confidence, row.intro_beat_offset_ms, row.intro_stability, row.intro_downbeat_phase) =
                (g.bpm, g.confidence, g.offset_ms, g.stability, g.downbeat_phase);
            row.intro_beats_per_bar = g.beats_per_bar;
            (row.intro_grid_from_ms, row.intro_grid_to_ms) = g.span_ms.unwrap_or((0, 0));
            row.intro_grid_source = GRID_NEURAL;
        }
        (MixEnd::Outro, Some(g)) => {
            (row.outro_bpm, row.outro_bpm_confidence, row.outro_beat_offset_ms, row.outro_stability, row.outro_downbeat_phase) =
                (g.bpm, g.confidence, g.offset_ms, g.stability, g.downbeat_phase);
            row.outro_beats_per_bar = g.beats_per_bar;
            (row.outro_grid_from_ms, row.outro_grid_to_ms) = g.span_ms.unwrap_or((0, 0));
            row.outro_grid_source = GRID_NEURAL;
        }
        (MixEnd::Intro, None) => row.intro_grid_source = row.intro_grid_source.max(GRID_CHECKED),
        (MixEnd::Outro, None) => row.outro_grid_source = row.outro_grid_source.max(GRID_CHECKED),
    }
    adopted.is_some()
}

/// Keeps the model's grids and marks from `old` in a fresh classical measurement of the same file (lengths within
/// a second) under the same analysis version. A newer version measures everything again, the model's ends too.
pub fn carry(old: &TrackAnalysis, fresh: &mut TrackAnalysis) {
    if (old.duration_ms - fresh.duration_ms).abs() > 1000 || old.analysis_version < super::ANALYSIS_VERSION {
        return;
    }
    if old.intro_grid_source == GRID_NEURAL {
        (fresh.intro_bpm, fresh.intro_bpm_confidence, fresh.intro_beat_offset_ms, fresh.intro_stability, fresh.intro_downbeat_phase) =
            (old.intro_bpm, old.intro_bpm_confidence, old.intro_beat_offset_ms, old.intro_stability, old.intro_downbeat_phase);
        fresh.intro_beats_per_bar = old.intro_beats_per_bar;
        (fresh.intro_grid_from_ms, fresh.intro_grid_to_ms) = (old.intro_grid_from_ms, old.intro_grid_to_ms);
    }
    if old.outro_grid_source == GRID_NEURAL {
        (fresh.outro_bpm, fresh.outro_bpm_confidence, fresh.outro_beat_offset_ms, fresh.outro_stability, fresh.outro_downbeat_phase) =
            (old.outro_bpm, old.outro_bpm_confidence, old.outro_beat_offset_ms, old.outro_stability, old.outro_downbeat_phase);
        fresh.outro_beats_per_bar = old.outro_beats_per_bar;
        (fresh.outro_grid_from_ms, fresh.outro_grid_to_ms) = (old.outro_grid_from_ms, old.outro_grid_to_ms);
    }
    fresh.intro_grid_source = fresh.intro_grid_source.max(old.intro_grid_source);
    fresh.outro_grid_source = fresh.outro_grid_source.max(old.outro_grid_source);
    // The beats of an end the model has read (and will not read again) are its.
    if fresh.intro_grid_source >= GRID_CHECKED && !old.intro_beats.is_empty() {
        fresh.intro_beats = old.intro_beats.clone();
    }
    if fresh.outro_grid_source >= GRID_CHECKED && !old.outro_beats.is_empty() {
        fresh.outro_beats = old.outro_beats.clone();
    }
    if old.intro_grid_source >= GRID_CHECKED {
        (fresh.intro_end_ms, fresh.drop_ms, fresh.vocal_start_ms) = (old.intro_end_ms, old.drop_ms, old.vocal_start_ms);
    }
    if old.outro_grid_source >= GRID_CHECKED {
        (fresh.outro_start_ms, fresh.last_drop_ms, fresh.vocal_end_ms) = (old.outro_start_ms, old.last_drop_ms, old.vocal_end_ms);
    }
    for (fresh, old, read) in [
        (&mut fresh.head, &old.head, old.intro_grid_source >= GRID_CHECKED),
        (&mut fresh.tail, &old.tail, old.outro_grid_source >= GRID_CHECKED),
    ] {
        if let (Some(fresh), Some(old), true) = (fresh, old, read) {
            // Measured again it can be a few steps longer or shorter.
            let n = fresh.levels.len();
            fresh.parts = (0..4).filter(|_| !old.part(0).is_empty()).flat_map(|k| { let part = old.part(k); (0..n).map(move |i| part[i.min(part.len() - 1)]) }).collect();
        }
    }
    // So are the parts it found and the singing, on the bars that are still there.
    for (fresh, old, read) in [
        (&mut fresh.intro_bars, &old.intro_bars, old.intro_grid_source >= GRID_CHECKED),
        (&mut fresh.outro_bars, &old.outro_bars, old.outro_grid_source >= GRID_CHECKED),
    ] {
        for bar in fresh.iter_mut().filter(|_| read) {
            if let Ok(i) = old.binary_search_by_key(&bar.start_ms, |b| b.start_ms) {
                (bar.change, bar.voice) = (old[i].change, old[i].voice);
            }
        }
    }
}

/// Whether the model has yet to look at `end` of `row`.
pub fn needs_end(row: &TrackAnalysis, end: MixEnd) -> bool {
    match end {
        MixEnd::Intro => row.intro_grid_source < GRID_CHECKED,
        MixEnd::Outro => row.outro_grid_source < GRID_CHECKED,
    }
}

/// Whether the model has yet to look at either end of a row with these grid sources.
pub fn needs_model(intro: i32, outro: i32) -> bool {
    intro.min(outro) < GRID_CHECKED
}

/// The stretch the model reads at `end`, ms: the first or last [`READ_MS`] of the music, clipped to `have`.
pub fn window(row: &TrackAnalysis, end: MixEnd, have: (i64, i64)) -> Option<(i64, i64)> {
    let (start, stop) = (row.silence_start_ms.max(0), row.silence_end_ms);
    if stop <= start {
        return None;
    }
    let (from, to) = match end {
        MixEnd::Intro => (start, (start + READ_MS).min(stop)),
        MixEnd::Outro => {
            // Usually leave on the closing breakdown. If the singer carries
            // on through at least half a short coda, keep its beats too: the
            // next song can supply the drums. Keep at least half the grid
            // window before the breakdown to establish the tempo.
            let coda = stop.saturating_sub(row.exit_ms);
            let sung = (1..=GRID_MS / 2).contains(&coda) && row.vocal_end_ms >= stop - coda / 2;
            let stop = if !sung && row.exit_ms.saturating_sub(start) >= GRID_MS { row.exit_ms } else { stop };
            ((stop - READ_MS).max(start), stop)
        }
    };
    let (from, to) = (from.max(have.0), to.min(have.1));
    (to - from >= MIN_WINDOW_MS).then_some((from, to))
}

/// One end of a song as the model reads it: mono samples from `from_ms` into the song.
pub struct Cut {
    pub end: MixEnd,
    pub from_ms: i64,
    pub rate: u32,
    pub x: Vec<f32>,
}

/// The rate the model reads at, near which [`Ends`] keeps its samples.
const MODEL_RATE: f64 = 22_050.0;

/// The first and last [`ENDS_MS`] of a song as it is decoded, mono, decimated by averaging to about 22 kHz. Sized
/// once, so feeding never allocates.
pub struct Ends {
    /// Samples averaged into one.
    k: usize,
    rate: u32,
    head: Vec<f32>,
    ring: Vec<f32>,
    at: usize,
    /// Samples kept so far.
    total: u64,
    sum: f32,
    summed: usize,
}

impl Ends {
    pub fn new(rate: u32) -> Ends {
        let k = ((rate as f64 / MODEL_RATE).round() as usize).max(1);
        let rate = (rate as usize / k) as u32;
        let len = (ENDS_MS as u64 * rate as u64 / 1000) as usize;
        Ends { k, rate, head: Vec::with_capacity(len), ring: vec![0.0; len], at: 0, total: 0, sum: 0.0, summed: 0 }
    }

    /// The rate the samples are kept at.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Interleaved samples of `channels` channels.
    pub fn feed(&mut self, x: &[f32], channels: usize) {
        let ch = channels.max(1);
        let scale = 1.0 / (ch * self.k) as f32;
        for frame in x.chunks_exact(ch) {
            self.sum += frame.iter().sum::<f32>();
            self.summed += 1;
            if self.summed < self.k {
                continue;
            }
            let v = self.sum * scale;
            (self.sum, self.summed) = (0.0, 0);
            if self.head.len() < self.head.capacity() {
                self.head.push(v);
            }
            if !self.ring.is_empty() {
                self.ring[self.at] = v;
                self.at = (self.at + 1) % self.ring.len();
            }
            self.total += 1;
        }
    }

    /// The song's first samples; they start at 0 ms.
    pub fn head(&self) -> &[f32] {
        &self.head
    }

    /// The song's last samples, oldest first, and their start in ms. Reorders the ring: call when the song is done.
    pub fn tail(&mut self) -> (&[f32], i64) {
        let kept = (self.total as usize).min(self.ring.len());
        if self.total as usize >= self.ring.len() {
            self.ring.rotate_left(self.at);
            self.at = 0;
        }
        let start_ms = ((self.total - kept as u64) * 1000 / self.rate.max(1) as u64) as i64;
        (&self.ring[..kept], start_ms)
    }

    /// The ends of `row`'s song the model has yet to look at, cut out for a reader that runs elsewhere ([`read`]).
    pub fn cuts(&mut self, row: &TrackAnalysis) -> Vec<Cut> {
        let rate = self.rate.max(1);
        [MixEnd::Intro, MixEnd::Outro].into_iter().filter(|&end| needs_end(row, end)).filter_map(|end| {
            let (x, start) = match end {
                MixEnd::Intro => (self.head(), 0),
                MixEnd::Outro => self.tail(),
            };
            let (from, to) = window(row, end, (start, start + x.len() as i64 * 1000 / rate as i64))?;
            let at = |ms: i64| ((ms - start) * rate as i64 / 1000).clamp(0, x.len() as i64) as usize;
            Some(Cut { end, from_ms: from, rate, x: x[at(from)..at(to)].to_vec() })
        }).collect()
    }

    /// Read each end on demand. On short songs the two cuts can be
    /// identical. Run the network once, still fitting a grid at each end.
    #[cfg(feature = "neural-beats")]
    pub fn reader<'a>(&'a mut self, model: &'a super::neural::RhythmModel, row: &'a TrackAnalysis) -> impl FnMut(MixEnd) -> EndRead + 'a {
        let rate = self.rate.max(1);
        let whole = self.total <= self.ring.len() as u64;
        let mut outro = None;
        move |end| {
            if let (MixEnd::Outro, Some(read)) = (end, outro.take()) {
                return read;
            }
            let (x, start) = match end {
                MixEnd::Intro => (self.head(), 0),
                MixEnd::Outro => self.tail(),
            };
            let have = (start, start + x.len() as i64 * 1000 / rate as i64);
            let Some((from, to)) = window(row, end, have) else { return EndRead::default() };
            let both = whole && end == MixEnd::Intro && needs_end(row, MixEnd::Outro) && window(row, MixEnd::Outro, have) == Some((from, to));
            let at = |ms: i64| ((ms - start) * rate as i64 / 1000).clamp(0, x.len() as i64) as usize;
            let (read, other) = read_window(model, &x[at(from)..at(to)], rate, end, from, both);
            outro = other;
            read
        }
    }
}

/// Read one end of a song. The mono samples in `x` start `from_ms` into the file.
/// Keep beats over the full cut and fit a grid to the [`GRID_MS`] next to the mix.
#[cfg(feature = "neural-beats")]
pub fn read(model: &super::neural::RhythmModel, x: &[f32], rate: u32, end: MixEnd, from_ms: i64) -> EndRead {
    read_window(model, x, rate, end, from_ms, false).0
}

/// On a syncopated stretch the model may slip onto the off-beats: half a beat too soon, and after some bars half a beat
/// again. The beats between two such slips put back where the rest of them run, when they are the fewer. Bars start on
/// the beat they would have.
#[cfg(any(test, feature = "neural-beats"))]
fn back_on_the_beat(beats: Vec<f64>, downbeats: Vec<f64>) -> (Vec<f64>, Vec<f64>) {
    let mut gaps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    if gaps.len() < 3 * COUNT_BEATS {
        return (beats, downbeats);
    }
    let own = gaps.clone();
    gaps.sort_by(f64::total_cmp);
    let beat = gaps[gaps.len() / 2];
    let usual = |i: usize| own.get(i).is_none_or(|g| (0.85..=1.15).contains(&(g / beat)));
    // The beat after each slip.
    let slips: Vec<usize> = (0..own.len()).filter(|&i| (0.4..=0.6).contains(&(own[i] / beat)) && (i == 0 || usual(i - 1)) && usual(i + 1)).map(|i| i + 1).collect();
    let off: usize = slips.as_chunks::<2>().0.iter().map(|s| s[1] - s[0]).sum();
    if slips.len() < 2 || !slips.len().is_multiple_of(2) || 2 * off > beats.len() {
        return (beats, downbeats);
    }
    let mut out = beats.clone();
    let mut bars = downbeats.clone();
    let starts_bar = |t: f64| downbeats.iter().any(|d| (d - t).abs() < 1e-6);
    let mut gone = Vec::new();
    for s in slips.as_chunks::<2>().0 {
        // Each moved half a beat on, onto the middle of the gap after it; the last one is the slip's own beat.
        for i in s[0]..s[1] {
            let to = if i + 1 < s[1] { (beats[i] + beats[i + 1]) / 2.0 } else { beats[s[1]] };
            out[i] = to;
        }
        gone.push(s[1] - 1);
        // The bars as they were counted before the slip.
        bars.retain(|d| !(s[0]..s[1]).any(|i| (beats[i] - d).abs() < 1e-6));
        let last = (0..s[0]).rev().find(|&i| starts_bar(beats[i]));
        let length = last.and_then(|l| (0..l).rev().find(|&i| starts_bar(beats[i])).map(|p| l - p)).filter(|n| (3..=4).contains(n)).unwrap_or(4);
        if let Some(l) = last {
            bars.extend((l + length..s[1] - 1).step_by(length).filter(|&i| i >= s[0]).map(|i| out[i]));
        }
    }
    let mut i = 0;
    out.retain(|_| {
        i += 1;
        !gone.contains(&(i - 1))
    });
    bars.sort_by(f64::total_cmp);
    (out, bars)
}

/// The model may count a guitar's opening at half the band's beat, or an ending at twice it. One count all through, the
/// one nearest the song's start or end, where it is mixed: every other beat of a stretch at twice it left out, one put
/// between two of a stretch at half. Beats, and those of them that start a bar, seconds.
#[cfg(any(test, feature = "neural-beats"))]
fn one_count(beats: Vec<f64>, downbeats: Vec<f64>, end: MixEnd) -> (Vec<f64>, Vec<f64>) {
    let median = |x: &[f64]| {
        let mut gaps: Vec<f64> = x.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        gaps.sort_by(f64::total_cmp);
        gaps[gaps.len() / 2]
    };
    if beats.len() < 3 * COUNT_BEATS {
        return (beats, downbeats);
    }
    let edge = if end == MixEnd::Intro { &beats[..COUNT_BEATS] } else { &beats[beats.len() - COUNT_BEATS..] };
    let mut beat = median(edge);
    let level = |x: &[f64]| median(x) / beat;
    let flips = beats.windows(COUNT_BEATS).any(|w| (1.85..=2.15).contains(&level(w)) || (0.465..=0.54).contains(&level(w)));
    if !flips {
        return (beats, downbeats);
    }
    // From the edge inwards, so on a mirrored clock for an ending.
    let sign = if end == MixEnd::Intro { 1.0 } else { -1.0 };
    let mut from: Vec<f64> = beats.iter().map(|t| t * sign).collect();
    from.sort_by(f64::total_cmp);
    let starts_bar = |t: f64| downbeats.iter().any(|d| (d * sign - t).abs() < 1e-6);
    // Each beat kept, whether the model starts a bar on it, and whether the stretch around it was counted otherwise.
    let mut kept = vec![(from[0], starts_bar(from[0]), false)];
    let mut i = 0;
    while i + 1 < from.len() {
        let gap = from[i + 1] - from[i];
        let ratio = gap / beat;
        if (0.4..=0.62).contains(&ratio) && i + 2 >= from.len() {
            break;
        }
        if (0.4..=0.62).contains(&ratio) && (0.8..=1.2).contains(&((from[i + 2] - from[i]) / beat)) {
            i += 2;
            kept.push((from[i], starts_bar(from[i]), true));
        } else {
            i += 1;
            if (1.75..=2.25).contains(&ratio) {
                kept.push((from[i] - gap / 2.0, false, true));
            }
            kept.push((from[i], starts_bar(from[i]), (1.75..=2.25).contains(&ratio)));
        }
        let last = kept[kept.len() - 1].0 - kept[kept.len() - 2].0;
        if (0.9..=1.1).contains(&(last / beat)) {
            beat += 0.1 * (last - beat);
        }
    }
    // Bars as long as where the count was right.
    let own: Vec<usize> = kept.iter().enumerate().filter(|(_, b)| b.1 && !b.2).map(|(i, _)| i).collect();
    let mut lengths: Vec<usize> = own.windows(2).map(|w| w[1] - w[0]).collect();
    lengths.sort_unstable();
    let bar = lengths.get(lengths.len() / 2).copied().filter(|n| (3..=4).contains(n)).unwrap_or(4);
    let first = own.first().copied().or_else(|| kept.iter().position(|b| b.1)).unwrap_or(0);
    let mut since = bar - first % bar;
    let bars: Vec<bool> = kept.iter().map(|&(_, model, otherwise)| {
        let starts = if otherwise { since >= bar } else { model && since + 1 >= bar || since > bar };
        since = if starts { 1 } else { since + 1 };
        starts
    }).collect();
    let mut out: Vec<(f64, bool)> = kept.iter().zip(bars).map(|(b, starts)| (b.0 * sign, starts)).collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    (out.iter().map(|b| b.0).collect(), out.iter().filter(|b| b.1).map(|b| b.0).collect())
}

/// The model may count a stretch of a song in four in halves: each two bars of two in a row there are one of four, in
/// step with the fours around them, the longer run of those where the two sides differ. A bar of two by itself is the
/// song's own.
#[cfg(any(test, feature = "neural-beats"))]
pub(super) fn whole_bars(beats: &[f64], mut downbeats: Vec<f64>) -> Vec<f64> {
    let at: Vec<usize> = downbeats.iter().filter_map(|d| beats.iter().position(|b| (b - d).abs() < 1e-6)).collect();
    let long: Vec<usize> = at.windows(2).map(|w| w[1] - w[0]).collect();
    let count = |n: usize| long.iter().filter(|&&x| x == n).count();
    if at.len() != downbeats.len() || count(4) < 2 || count(4) + count(2) < 3 * (long.len() - count(4) - count(2)) {
        return downbeats;
    }
    // How many fours run on from here, one way or the other.
    let after = |i: usize| long[i..].iter().take_while(|&&x| x == 4).count();
    let before = |i: usize| long[..i].iter().rev().take_while(|&&x| x == 4).count();
    let mut gone = vec![false; at.len()];
    let mut i = 0;
    while i < long.len() {
        let run = long[i..].iter().take_while(|&&x| x == 2).count();
        if run >= 2 {
            let odd = run % 2 == 1 && after(i + run) > before(i);
            (i + 1 + usize::from(odd)..i + run).step_by(2).for_each(|k| gone[k] = true);
        }
        i += run.max(1);
    }
    let mut gone = gone.into_iter();
    downbeats.retain(|_| !gone.next().unwrap_or(false));
    downbeats
}

/// Beats a count is told from.
#[cfg(any(test, feature = "neural-beats"))]
const COUNT_BEATS: usize = 8;

#[cfg(feature = "neural-beats")]
fn read_window(model: &super::neural::RhythmModel, x: &[f32], rate: u32, end: MixEnd, from_ms: i64, both: bool) -> (EndRead, Option<EndRead>) {
    let (mut t, whole) = model.track_end(x, rate, end);
    (t.beats, t.downbeats) = back_on_the_beat(std::mem::take(&mut t.beats), std::mem::take(&mut t.downbeats));
    (t.beats, t.downbeats) = one_count(std::mem::take(&mut t.beats), std::mem::take(&mut t.downbeats), end);
    t.downbeats = whole_bars(&t.beats, std::mem::take(&mut t.downbeats));
    // To track time before the grid is fitted.
    let from_s = from_ms as f64 / 1000.0;
    t.beats.iter_mut().chain(t.downbeats.iter_mut()).for_each(|v| *v += from_s);
    // The window's onsets: the attacks its beats are moved onto, and what a run's beats are checked against.
    let (onset, fps, t0) = super::analysis::Analyzer::onsets(rate, x);
    let beats: Vec<_> = super::refine(&t.beats, &onset, fps, t0 + from_s)
        .into_iter()
        .zip(&t.beats)
        .map(|((at, sure), b)| Beat { at_ms: (at * 1000.0).round() as i64, downbeat: t.downbeats.iter().any(|d| (d - b).abs() < 1e-6), sure })
        .collect();
    let heard = |g: &super::neural::NeuralGrid| {
        g.span_s.is_some_and(|(a, b)| super::tempo::on_beat(&onset, fps, t0 + from_s, 60.0 / g.bpm, g.offset_s, (a, b)) >= super::tempo::RUN_MIN_ON_BEAT)
    };
    let span = x.len() as f64 / rate as f64;
    let fit = |end: MixEnd| {
        let near = if end == MixEnd::Intro { from_s..from_s + GRID_MS as f64 / 1000.0 } else { from_s + span - GRID_MS as f64 / 1000.0..from_s + span };
        let near = super::neural::Tracked {
            beats: t.beats.iter().copied().filter(|b| near.contains(b)).collect(),
            downbeats: t.downbeats.iter().copied().filter(|b| near.contains(b)).collect(),
            parts: Vec::new(),
            voice: Vec::new(),
            shares: Vec::new(),
        };
        super::neural::grid(&near, end == MixEnd::Outro, heard).map(|g| EndGrid {
            bpm: g.bpm,
            offset_ms: g.offset_s * 1000.0,
            confidence: g.confidence,
            stability: g.stability,
            downbeat_phase: g.downbeat_phase,
            beats_per_bar: g.beats_per_bar,
            other_phase: g.other_phase,
            anchor_ms: g.anchor_s * 1000.0,
            span_ms: g.span_s.map(|(a, b)| ((a * 1000.0).round() as i64, (b * 1000.0).round() as i64)),
        })
    };
    // An ending is read back from its end: its first frame may lie some way into what was handed over.
    let late = if end == MixEnd::Intro { 0.0 } else { (span - t.parts.len() as f64 / super::neural::FPS).max(0.0) };
    let from_ms = ((from_s + late) * 1000.0).round() as i64;
    let (parts, voice) = (Parts { from_ms, sure: std::mem::take(&mut t.parts) }, Parts { from_ms, sure: std::mem::take(&mut t.voice) });
    let other = (both && whole).then(|| EndRead { grid: fit(MixEnd::Outro), beats: beats.clone(), parts: parts.clone(), voice: voice.clone(), shares: t.shares.clone() });
    (EndRead { grid: fit(end), beats, parts, voice, shares: t.shares }, other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cuts for a reader elsewhere are the song's own samples from where they say they start.
    #[test]
    fn cuts_are_the_music_at_either_end() {
        let rate = 22_050;
        let mut ends = Ends::new(rate);
        let song: Vec<f32> = (0..rate as usize * 90).map(|i| i as f32).collect();
        ends.feed(&song, 1);
        let row = TrackAnalysis { duration_ms: 90_000, silence_start_ms: 500, silence_end_ms: 88_000, ..TrackAnalysis::default() };
        let cuts = ends.cuts(&row);
        assert_eq!(cuts.len(), 2);
        for cut in &cuts {
            let first = cut.from_ms * rate as i64 / 1000;
            assert!((cut.x[0] as i64 - first).abs() <= rate as i64 / 500, "{:?} from {} ms: sample {}", cut.end, cut.from_ms, cut.x[0]);
            assert!(cut.x.len() >= 30 * rate as usize);
        }
        assert_eq!(cuts[0].from_ms, 500);
        assert!(*cuts[1].x.last().unwrap() as i64 <= 88 * rate as i64 + 100);
        let half = TrackAnalysis { intro_grid_source: GRID_CHECKED, ..row };
        assert_eq!(ends.cuts(&half).len(), 1, "one end left to look at");
    }

    fn grid_only(grid: Option<EndGrid>) -> EndRead {
        EndRead { grid, ..EndRead::default() }
    }

    /// The model's beats replace an end's when it read enough of them, and a fresh classical measurement of the same
    /// file keeps them.
    #[test]
    fn the_models_beats_are_kept() {
        let beats: Vec<Beat> = (0..12).map(|i| Beat { at_ms: 1_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        let mut r = row();
        merge(&mut r, MixEnd::Intro, &EndRead { beats: beats.clone(), ..EndRead::default() });
        merge(&mut r, MixEnd::Outro, &EndRead { beats: beats[..4].to_vec(), ..EndRead::default() });
        assert_eq!((&r.intro_beats, r.outro_beats.is_empty()), (&beats, true), "too few beats change nothing");
        let mut fresh = TrackAnalysis { intro_beats: vec![Beat::default()], ..row() };
        carry(&r, &mut fresh);
        assert_eq!(fresh.intro_beats, beats);
    }

    fn row() -> TrackAnalysis {
        TrackAnalysis {
            song_id: "s".into(),
            analysis_version: super::super::ANALYSIS_VERSION,
            duration_ms: 200_000,
            silence_start_ms: 1_500,
            silence_end_ms: 198_000,
            intro_bpm: 100.0,
            intro_bpm_confidence: 0.3,
            outro_bpm: 101.0,
            outro_bpm_confidence: 0.9,
            outro_stability: 0.9,
            beats_per_bar: 4,
            ..Default::default()
        }
    }

    fn phrase(start: i64) -> Vec<Beat> {
        (0..16).map(|i| Beat { at_ms: start + 500 * i, downbeat: i % 4 == 0, sure: true }).collect()
    }

    /// The model's singing takes the place of the measured one, a guitar solo's too: where it starts and ends, each bar's
    /// share, and nobody where it hears nobody. What it did not read stays.
    #[test]
    fn the_models_singing_replaces_the_measured_one() {

        let bars = |from: i64| (0..15).map(|i| BarProfile { start_ms: from + 2_000 * i, voice: 0.9, ..BarProfile::default() }).collect::<Vec<_>>();
        let row = TrackAnalysis { duration_ms: 200_000, silence_end_ms: 200_000, vocal_start_ms: 100, vocal_end_ms: 199_000, intro_bars: bars(0), outro_bars: bars(170_000), ..TrackAnalysis::default() };
        let voice = |from_ms: i64, sung: &[(i64, i64)]| {
            let sure = (0..1_500).map(|i| Some(if sung.iter().any(|s| (s.0..s.1).contains(&(from_ms + i * 20))) { 0.9 } else { 0.1 })).collect();
            EndRead { voice: Parts { from_ms, sure }, ..EndRead::default() }
        };
        // A stray half second is no singer.
        let mut r = row.clone();
        merge(&mut r, MixEnd::Intro, &voice(0, &[(3_000, 3_300), (12_000, 30_000)]));
        assert_eq!((r.vocal_start_ms, r.vocal_end_ms), (12_000, 199_000));
        assert_eq!((r.intro_bars[1].voice, r.intro_bars[5].voice, r.intro_bars[6].voice), (0.15, 0.0, 1.0));
        merge(&mut r, MixEnd::Outro, &voice(170_000, &[(170_000, 181_500)]));
        assert_eq!((r.vocal_start_ms, r.vocal_end_ms), (12_000, 181_500));
        assert_eq!((r.outro_bars[2].voice, r.outro_bars[10].voice), (1.0, 0.0));
        // Nobody at either end: the singing is between them, and none is left of a song that was only taken to sing there.
        let mut r = row.clone();
        merge(&mut r, MixEnd::Intro, &voice(0, &[]));
        merge(&mut r, MixEnd::Outro, &voice(170_000, &[]));
        assert_eq!((r.vocal_start_ms, r.vocal_end_ms), (29_980, 170_000));
        let mut r = TrackAnalysis { vocal_end_ms: 20_000, ..row.clone() };
        merge(&mut r, MixEnd::Intro, &voice(0, &[]));
        assert_eq!((r.vocal_start_ms, r.vocal_end_ms), (0, 0));
        // A singer the measurement missed.
        let mut r = TrackAnalysis { vocal_start_ms: 0, vocal_end_ms: 0, ..row.clone() };
        merge(&mut r, MixEnd::Outro, &voice(170_000, &[(175_000, 190_000)]));
        assert_eq!((r.vocal_start_ms, r.vocal_end_ms), (175_000, 190_000));
        // A model that does not say.
        let mut r = row.clone();
        merge(&mut r, MixEnd::Intro, &EndRead::default());
        assert_eq!((r.vocal_start_ms, r.intro_bars[0].voice), (100, 0.9));
    }

    #[test]
    fn a_stretch_on_the_off_beats_is_put_back() {
        // Sixty beats of half a second, of which twelve were heard half a beat early.
        let right: Vec<f64> = (0..60).map(|i| 1.0 + i as f64 * 0.5).collect();
        let slipped: Vec<f64> = (0..20).map(|i| right[i]).chain((0..12).map(|i| right[20 + i] - 0.25)).chain((31..60).map(|i| right[i])).collect();
        let downbeats: Vec<f64> = right.iter().step_by(4).copied().filter(|t| !(11.0..16.4).contains(t)).collect();
        let (beats, bars) = back_on_the_beat(slipped, downbeats);
        assert_eq!(beats.len(), 60, "{beats:?}");
        assert!(beats.iter().zip(&right).all(|(a, b)| (a - b).abs() < 1e-6), "{beats:?}");
        assert!(bars.windows(2).all(|w| (w[1] - w[0] - 2.0).abs() < 1e-6), "{bars:?}");
        // One slip alone may be the song's own bar cut short.
        let once: Vec<f64> = (0..60).map(|i| 1.0 + i as f64 * 0.5 - if i >= 30 { 0.25 } else { 0.0 }).collect();
        assert_eq!(back_on_the_beat(once.clone(), Vec::new()).0, once);
    }

    #[test]
    fn a_count_that_doubles_is_kept_at_the_one_near_the_edge() {
        // Twenty beats at 90 BPM, a bar every four, then the band counted twice as fast.
        let slow: Vec<f64> = (0..20).map(|i| 1.0 + i as f64 * 2.0 / 3.0).collect();
        let from = slow[19] + 2.0 / 3.0;
        let fast: Vec<f64> = (0..48).map(|i| from + i as f64 / 3.0).collect();
        let beats: Vec<f64> = slow.iter().chain(&fast).copied().collect();
        let downbeats: Vec<f64> = slow.iter().step_by(4).chain(fast.iter().step_by(4)).copied().collect();
        let even = |t: &[f64], gap: f64| t.windows(2).all(|w| (w[1] - w[0] - gap).abs() < 1e-6);
        let (b, d) = one_count(beats.clone(), downbeats.clone(), MixEnd::Intro);
        assert!(even(&b, 2.0 / 3.0) && b.len() == 44, "{b:?}");
        assert!(even(&d, 8.0 / 3.0) && (d[0] - 1.0).abs() < 1e-9, "{d:?}");
        // An ending keeps the count it ends in.
        let (b, d) = one_count(beats, downbeats, MixEnd::Outro);
        assert!(even(&b, 1.0 / 3.0), "{b:?}");
        assert!(even(&d, 4.0 / 3.0), "{d:?}");
        // A tempo that only drifts is left alone.
        let drifts: Vec<f64> = (0..60).scan(0.0, |t, i| { *t += 0.5 + i as f64 * 0.002; Some(*t) }).collect();
        assert_eq!(one_count(drifts.clone(), vec![drifts[0]], MixEnd::Intro), (drifts.clone(), vec![drifts[0]]));
    }

    #[test]
    fn a_stretch_counted_in_halves_is_joined_to_the_fours_around_it() {
        let beats: Vec<f64> = (0..200).map(|i| 0.5 * i as f64).collect();
        let bars = |lengths: &[usize]| {
            let mut at = 1;
            let mut out = vec![0.5];
            for n in lengths {
                at += n;
                out.push(0.5 * at as f64);
            }
            out
        };
        for (heard, own) in [
            (vec![4, 4, 2, 2, 2, 2, 4, 4], vec![4, 4, 4, 4, 4, 4]),
            // An odd one out goes where fewer fours follow.
            (vec![4, 4, 4, 2, 2, 2, 4], vec![4, 4, 4, 4, 2, 4]),
            (vec![4, 2, 2, 2, 4, 4, 4], vec![4, 2, 4, 4, 4, 4]),
            (vec![2, 2, 2, 2, 4, 4], vec![4, 4, 4, 4]),
            // Its own bar of two, a song in two and one in three stay.
            (vec![4, 4, 2, 4, 4, 4, 2, 4], vec![4, 4, 2, 4, 4, 4, 2, 4]),
            (vec![2; 12], vec![2; 12]),
            (vec![3, 3, 3, 2, 2, 3, 4, 4], vec![3, 3, 3, 2, 2, 3, 4, 4]),
        ] {
            assert_eq!(whole_bars(&beats, bars(&heard)), bars(&own), "{heard:?}");
        }
        assert_eq!(whole_bars(&beats, Vec::new()), Vec::<f64>::new());
    }

    #[test]
    fn bars_counted_in_two_become_the_models_fours() {
        let bars: Vec<BarProfile> = (0..9).map(|i| BarProfile { start_ms: 1_000 + 1_000 * i, level_db: if i < 5 { -10.0 } else { 0.0 }, pulse: (i % 2) as f32, repeat8: Some(0.5), ..BarProfile::default() }).collect();
        // Fours from the second half on.
        let beats: Vec<Beat> = (0..18).map(|i| Beat { at_ms: 1_000 + 500 * i, downbeat: i % 4 == 2, sure: true }).collect();
        let mut row = TrackAnalysis { duration_ms: 200_000, silence_end_ms: 200_000, beats_per_bar: 2, intro_bars: bars.clone(), ..TrackAnalysis::default() };
        merge(&mut row, MixEnd::Intro, &EndRead { beats: beats.clone(), ..EndRead::default() });
        assert_eq!(row.intro_bars.iter().map(|b| b.start_ms).collect::<Vec<_>>(), [1_000, 2_000, 4_000, 6_000, 8_000]);
        assert_eq!(row.intro_bars[1..].iter().map(|b| b.level_db.round()).collect::<Vec<_>>(), [-10.0, -10.0, 0.0, 0.0]);
        assert_eq!((row.intro_bars[1].pulse, row.intro_bars[1].repeat4), (0.5, Some(0.5)));
        // Twos stay twos.
        let mut row = TrackAnalysis { duration_ms: 200_000, silence_end_ms: 200_000, beats_per_bar: 2, intro_bars: bars.clone(), ..TrackAnalysis::default() };
        merge(&mut row, MixEnd::Intro, &EndRead { beats: beats.iter().enumerate().map(|(i, b)| Beat { downbeat: i % 2 == 0, ..*b }).collect(), ..EndRead::default() });
        assert_eq!(row.intro_bars.len(), bars.len());
    }

    /// Where the model heard a part begin is where the bars say the music changes, and only there. Beside its cut and past
    /// it the bars keep what was measured, and a fresh measurement of the file keeps the model's.
    #[test]
    fn the_models_parts_are_the_bars_changes() {
        let bars: Vec<_> = (0..20).map(|i| crate::types::BarProfile { start_ms: 1_000 + 2_000 * i, change: 0.5, ..Default::default() }).collect();
        let mut r = TrackAnalysis { intro_bars: bars.clone(), outro_bars: bars.clone(), intro_end_ms: 13_000, drop_ms: 29_000, ..row() };
        // From 3 s to 30 s: nothing but a part at 17 s, heard a frame late.
        let mut parts = Parts { from_ms: 0, sure: vec![None; 1_500] };
        parts.sure[150..].fill(Some(0.02));
        parts.sure[851] = Some(0.9);
        let beats = (0..60).map(|i| Beat { at_ms: 1_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        merge(&mut r, MixEnd::Intro, &EndRead { parts, beats, ..EndRead::default() });
        assert_eq!((r.intro_end_ms, r.drop_ms), (17_000, 29_000), "the intro ends with its part, and no part is near the drop");
        let changes: Vec<f32> = r.intro_bars.iter().map(|b| b.change).collect();
        assert_eq!(&changes[..3], &[0.5, 0.02, 0.02], "the first bar is beside the cut");
        assert_eq!((changes[7], changes[8], changes[9]), (0.02, 0.9, 0.02));
        assert_eq!(&changes[15..], &[0.5; 5], "not read");
        assert_eq!(r.outro_bars, bars);
        let mut fresh = TrackAnalysis { intro_bars: bars, ..row() };
        carry(&r, &mut fresh);
        assert_eq!((fresh.intro_end_ms, &fresh.intro_bars), (17_000, &r.intro_bars));
    }

    #[test]
    fn a_shorter_read_can_find_a_new_beat_without_moving_the_mix() {
        let mut r = TrackAnalysis {
            intro_bpm: 120., intro_bpm_confidence: 0.95, intro_stability: 0.9,
            intro_beats: phrase(2_000), ..row()
        };
        r.intro_beats[3].sure = false;
        let mut beats = phrase(2_004);
        beats[6].at_ms += 25;
        beats[7].at_ms += 25;
        beats[7].sure = false;
        let mut grid = EndGrid { bpm: 120.01, offset_ms: 4., confidence: 0.96, stability: 0.95, beats_per_bar: 4, ..EndGrid::default() };
        assert!(!merge(&mut r, MixEnd::Intro, &EndRead { grid: Some(grid), beats, ..EndRead::default() }));
        assert_eq!((r.intro_bpm, r.intro_grid_source), (120., GRID_CHECKED));
        assert_eq!((r.intro_beats[3].at_ms, r.intro_beats[3].sure), (3_500, false));
        assert_eq!(r.intro_beats[6].at_ms, 5_029, "a distinct, clear attack");
        assert_eq!((r.intro_beats[7].at_ms, r.intro_beats[7].sure), (5_500, true));
        // Almost the same starting beat but the clocks part within the next 30 seconds.
        grid.bpm = 120.5;
        assert!(merge(&mut r, MixEnd::Intro, &grid_only(Some(grid))));
        assert_eq!(r.intro_bpm, 120.5);
    }

    #[test]
    fn four_audible_bars_survive_an_unanchored_offbeat_read() {
        let mut r = TrackAnalysis { intro_beats: phrase(2_000), ..row() };
        let mut offbeats = phrase(2_250);
        for b in &mut offbeats {
            b.sure = !b.downbeat;
        }
        let grid = EndGrid { bpm: 120., offset_ms: 250., confidence: 0.95, stability: 0.96, beats_per_bar: 4, ..EndGrid::default() };
        let mut read = EndRead { grid: Some(grid), beats: offbeats, ..EndRead::default() };
        assert!(!merge(&mut r, MixEnd::Intro, &read));
        assert_eq!(r.intro_beats, phrase(2_000));
        read.beats[4].sure = true;
        assert!(merge(&mut r, MixEnd::Intro, &read));
        assert_eq!(r.intro_beats, read.beats);
    }

    #[test]
    fn the_closing_breakdown_does_not_erase_a_measured_coda() {
        let mut r = TrackAnalysis { exit_ms: 190_000, outro_beats: phrase(190_000), ..row() };
        let read = EndRead { beats: phrase(182_000), ..EndRead::default() };
        let mut quiet = r.clone();
        for b in &mut quiet.outro_beats {
            b.sure = false;
        }
        merge(&mut quiet, MixEnd::Outro, &read);
        assert_eq!(quiet.outro_beats, read.beats);
        merge(&mut r, MixEnd::Outro, &read);
        assert_eq!(&r.outro_beats[..16], &read.beats);
        assert_eq!(&r.outro_beats[16..], &phrase(190_000));
        let mut fresh = row();
        carry(&r, &mut fresh);
        assert_eq!(fresh.outro_beats, r.outro_beats);
    }

    #[test]
    fn grids_combined() {
        let mut r = row();
        let sure = EndGrid { bpm: 128.0, offset_ms: 120.0, confidence: 0.9, stability: 0.8, downbeat_phase: 2, beats_per_bar: 3, other_phase: None, anchor_ms: 0.0, span_ms: None };
        assert!(merge(&mut r, MixEnd::Intro, &grid_only(Some(sure))));
        assert_eq!((r.intro_bpm, r.intro_beat_offset_ms, r.intro_downbeat_phase, r.intro_beats_per_bar), (128.0, 120.0, 2, 3));
        assert_eq!(r.intro_grid_source, GRID_NEURAL);
        let unsure = EndGrid { stability: 0.2, ..sure };
        assert!(!merge(&mut r, MixEnd::Outro, &grid_only(Some(unsure))));
        assert_eq!((r.outro_bpm, r.outro_grid_source, r.outro_beats_per_bar), (101.0, GRID_CHECKED, 0));
        assert!(!needs_model(r.intro_grid_source, r.outro_grid_source));
        // Looking again without an answer never demotes a model grid.
        assert!(!merge(&mut r, MixEnd::Intro, &grid_only(None)));
        assert_eq!(r.intro_grid_source, GRID_NEURAL);

        // Unsettled bar is settled by classical grid or dropped.
        // Classical: 120 BPM from 250 ms, bars on beat 1.
        let r = TrackAnalysis { intro_bpm: 120.0, intro_beat_offset_ms: 250.0, intro_downbeat_phase: 1, intro_bpm_confidence: 0.2, ..row() };
        // The model: the same beats counted from 250 ms, bar on beat 3 or beat 1.
        let g = EndGrid { bpm: 120.2, offset_ms: 250.0, confidence: 1.0, stability: 1.0, downbeat_phase: 3, beats_per_bar: 4, other_phase: Some(1), anchor_ms: 15_250.0, span_ms: None };
        assert_eq!(settle_bar(&r, MixEnd::Intro, g).map(|g| (g.downbeat_phase, g.other_phase)), Some((1, None)));
        let mut merged = r.clone();
        assert!(merge(&mut merged, MixEnd::Intro, &grid_only(Some(g))));
        assert_eq!((merged.intro_bpm, merged.intro_downbeat_phase, merged.intro_grid_source), (120.2, 1, GRID_NEURAL));
        // Another tempo, or bars on neither candidate: cannot tell.
        assert!(settle_bar(&TrackAnalysis { intro_bpm: 90.0, ..r.clone() }, MixEnd::Intro, g).is_none());
        assert!(settle_bar(&TrackAnalysis { intro_downbeat_phase: 2, ..r.clone() }, MixEnd::Intro, g).is_none());
        let mut kept = r.clone();
        assert!(!merge(&mut kept, MixEnd::Intro, &grid_only(Some(EndGrid { other_phase: Some(2), downbeat_phase: 0, ..g }))));
        assert_eq!((kept.intro_bpm, kept.intro_grid_source), (120.0, GRID_CHECKED));
        // A settled bar needs nothing from the classical grid.
        assert_eq!(settle_bar(&TrackAnalysis { intro_bpm: 0.0, ..r }, MixEnd::Intro, EndGrid { other_phase: None, ..g }).map(|g| g.downbeat_phase), Some(3));
    }

    #[test]
    fn remeasure_keeps_model_work() {
        let mut old = row();
        merge(&mut old, MixEnd::Intro, &grid_only(Some(EndGrid { bpm: 128.0, offset_ms: 50.0, confidence: 1.0, stability: 1.0, downbeat_phase: 1, beats_per_bar: 4, other_phase: None, anchor_ms: 0.0, span_ms: None })));
        merge(&mut old, MixEnd::Outro, &grid_only(None));
        old.intro_beats = vec![Beat::default(); 12];
        let mut fresh = row();
        carry(&old, &mut fresh);
        assert_eq!((fresh.intro_bpm, fresh.intro_beat_offset_ms, fresh.intro_grid_source, fresh.intro_beats.len()), (128.0, 50.0, GRID_NEURAL, 12));
        assert_eq!((fresh.outro_bpm, fresh.outro_grid_source), (101.0, GRID_CHECKED));
        // An older analysis version is measured again whole: the model reads both ends again, beats and all.
        let older = TrackAnalysis { analysis_version: super::super::ANALYSIS_VERSION - 1, ..old.clone() };
        let mut fresh = row();
        carry(&older, &mut fresh);
        assert_eq!((fresh.intro_bpm, fresh.intro_grid_source, fresh.outro_grid_source, fresh.intro_beats.len()), (100.0, GRID_CLASSICAL, GRID_CLASSICAL, 0));
        // Its grid's span is carried.
        let mut spanned = row();
        merge(&mut spanned, MixEnd::Outro, &grid_only(Some(EndGrid { bpm: 101.0, offset_ms: 0.0, confidence: 1.0, stability: 1.0, downbeat_phase: 0, beats_per_bar: 4, other_phase: None, anchor_ms: 0.0, span_ms: Some((170_000, 190_000)) })));
        let mut fresh = row();
        carry(&spanned, &mut fresh);
        assert_eq!((fresh.outro_grid_from_ms, fresh.outro_grid_to_ms, fresh.outro_grid_source), (170_000, 190_000, GRID_NEURAL));
        // Another file under the same id starts again.
        let mut other = TrackAnalysis { duration_ms: 150_000, ..row() };
        carry(&old, &mut other);
        assert_eq!((other.intro_bpm, other.intro_grid_source, other.outro_grid_source), (100.0, GRID_CLASSICAL, GRID_CLASSICAL));
    }

    #[test]
    fn windows_and_ends() {
        let r = row();
        assert_eq!(window(&r, MixEnd::Intro, (0, 90_000)), Some((1_500, 59_500)));
        assert_eq!(window(&r, MixEnd::Outro, (100_000, 200_000)), Some((140_000, 198_000)));
        assert_eq!(window(&r, MixEnd::Intro, (0, 20_000)), Some((1_500, 20_000)));
        assert_eq!(window(&r, MixEnd::Outro, (0, 30_000)), None);
        // Before a closing breakdown, where a mix leaves.
        assert_eq!(window(&TrackAnalysis { exit_ms: 180_000, ..r.clone() }, MixEnd::Outro, (110_000, 200_000)), Some((122_000, 180_000)));
        let coda = TrackAnalysis { exit_ms: 190_000, vocal_end_ms: 197_900, ..r.clone() };
        assert_eq!(window(&coda, MixEnd::Outro, (110_000, 200_000)), Some((140_000, 198_000)));
        let stops = TrackAnalysis { vocal_end_ms: 190_100, ..coda };
        assert_eq!(window(&stops, MixEnd::Outro, (110_000, 200_000)), Some((132_000, 190_000)));
        assert_eq!(window(&TrackAnalysis { silence_end_ms: 0, ..r }, MixEnd::Intro, (0, 40_000)), None);

        // Ends keep head and tail mono decimated.
        let rate = 44_100u32;
        let mut e = Ends::new(rate);
        assert_eq!(e.rate(), 22_050);
        // 100 s of stereo whose mono is always 1.
        let frames = 100 * rate as usize;
        let x: Vec<f32> = (0..frames).flat_map(|i| [i as f32, 2.0 - i as f32]).collect();
        // Buffers that split a pair of frames.
        for piece in x.chunks(2 * 1001) {
            e.feed(piece, 2);
        }
        let kept = (ENDS_MS as usize) * 22_050 / 1000;
        assert_eq!(e.head().len(), kept);
        assert!(e.head().iter().all(|v| (*v - 1.0).abs() < 1e-6));
        let (tail, start) = e.tail();
        assert_eq!(tail.len(), kept);
        assert_eq!(start, ((frames / 2 - kept) * 1000 / 22_050) as i64);
        assert!(tail.iter().all(|v| (*v - 1.0).abs() < 1e-6));

        // A ramp: the tail is in order.
        let mut e = Ends::new(rate);
        let ramp: Vec<f32> = (0..frames).map(|i| i as f32).collect();
        e.feed(&ramp, 1);
        let (tail, _) = e.tail();
        assert!(tail.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(*tail.last().unwrap(), (frames - 2) as f32 + 0.5);

        // A song shorter than the ends.
        let mut e = Ends::new(48_000);
        e.feed(&vec![0.5; 48_000 * 10], 1);
        let (tail, start) = e.tail();
        assert_eq!((tail.len(), start, e.head().len()), (240_000, 0, 240_000));
    }

    #[test]
    fn the_parts_of_an_end_are_laid_on_its_own_levels() {
        // Read from 400 ms on: the drums 6 dB under the whole, the singers silent for the first 200 ms and 3 dB under it after.
        let shares = (0..20).map(|i| [12, 40, 40, if i < 5 { 255 } else { 6 }]).collect();
        let read = EndRead { voice: Parts { from_ms: 400, ..Parts::default() }, shares, ..EndRead::default() };
        let levels = read.levels(&[20, 20, 20, 30, 30], 0);
        assert_eq!(levels.len(), 4 * 5);
        assert_eq!(levels[..5], [32, 32, 32, 42, 42]);
        assert_eq!(levels[15..], [28, 28, 255, 36, 36], "before it was listened to, as in its first second; and never past the quietest there is");
        assert!(EndRead::default().levels(&[20, 20], 0).is_empty());
    }
}
