//! What the rhythm model reads at a song's ends, and how it joins what was measured there. Each end records whose grid it
//! holds. Only the reader requires `neural-beats`.

use crate::types::{Beat, Edge, TrackAnalysis};

use super::plan::{MIN_BPM_CONFIDENCE, MIN_STABILITY};

/// Whether this build carries the model's runtime (the `neural-beats` feature).
pub use nori_audio::NEURAL_BEATS as AVAILABLE;

/// Measured from the sound: the rhythm model has yet to read this end.
pub(crate) const GRID_CLASSICAL: i32 = 0;
/// The model read this end and the measured grid was kept.
pub const GRID_CHECKED: i32 = 1;
/// The model's grid.
pub const GRID_NEURAL: i32 = 2;

/// Covers the tempo curve and up to 16-bar phrases. Two runs of the rhythm model read 58 seconds.
pub(crate) const READ_MS: i64 = 58_000;
/// Fit a steady grid to the stretch closest to the transition.
pub(crate) const GRID_MS: i64 = 30_000;
/// Less music than this at an end is not worth a run.
const MIN_WINDOW_MS: i64 = 8_000;
/// Give the model two seconds of the preceding music when listening past
/// a breakdown. The coda and that overlap must fit in one 30-second pass.
const LEAD_IN_MS: i64 = 2_000;
const CODA_MS: core::ops::RangeInclusive<i64> = 800..=30_000 - LEAD_IN_MS;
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
        if from < self.from_ms || to <= from { return None; }
        let at = |ms: i64| ((ms - self.from_ms).max(0) / Self::STEP_MS) as usize;
        let frames = self.sure.get(at(from)..at(to).min(self.sure.len()))?;
        let (yes, read) = frames.iter().flatten().fold((0, 0), |(yes, read), &x| (yes + i64::from(x > 0.5), read + 1));
        if read * Self::STEP_MS * 10 < (to - from) * 8 {
            return None;
        }
        Some(yes as f32 / read as f32)
    }

    /// The surest reading around `ms`; None where nothing was read.
    pub(super) fn at(&self, ms: i64) -> Option<f32> {
        let i = (ms - self.from_ms + Self::STEP_MS / 2).div_euclid(Self::STEP_MS);
        (i - Self::REACH..=i + Self::REACH).filter_map(|i| *self.sure.get(usize::try_from(i).ok()?)?).reduce(f32::max)
    }
}

impl EndRead {
    /// Whether there are enough beats here to weigh against the measured ones.
    pub(super) fn has_beats(&self) -> bool { self.beats.len() >= MIN_MODEL_BEATS }

    const SHARE_MS: i64 = 2 * Parts::STEP_MS;
    const SECOND: usize = (1_000 / Self::SHARE_MS) as usize;

    /// The level of each part at an end of a song whose own is `levels` every [`Edge::LEVEL_MS`] from `from_ms`.
    fn levels(&self, levels: &[u8], from_ms: i64) -> Vec<u8> {
        let n = self.shares.len();
        if n == 0 { return Vec::new(); }
        // Each prediction already spans 200 ms, centered between two
        // 20 ms frames. Weight it toward the center of the level block
        // so an attack in the next block doesn't spill into this one.
        let first = self.voice.from_ms + Parts::STEP_MS / 2;
        let after = |t: i64| (t.div_euclid(Self::SHARE_MS) + 1).clamp(0, n as i64) as usize;
        let mut parts = vec![0; 4 * levels.len()];
        for (i, &level) in levels.iter().enumerate() {
            let start = from_ms + i as i64 * Edge::LEVEL_MS - first;
            let end = start + Edge::LEVEL_MS;
            let mut rows = after(start)..after(end - 1);
            // Outside the read, use the nearest second with equal weights.
            let outside = rows.is_empty();
            if outside {
                rows = if end <= 0 { 0..n.min(Self::SECOND) } else { n.saturating_sub(Self::SECOND)..n };
            }
            let mut power = [0.0; 4];
            let mut total = 0.0;
            for k in rows {
                let t = k as i64 * Self::SHARE_MS;
                let weight = if outside { 1.0 } else { (t - start).min(end - t) as f64 };
                for (p, l) in power.iter_mut().zip(self.shares[k]) {
                    *p += weight * super::loudness::edge_power(l);
                }
                total += weight;
            }
            for (p, out) in power.into_iter().zip(parts[i..].iter_mut().step_by(levels.len())) {
                *out = (f64::from(level) - 20.0 * (p / total).log10()).round() as u8;
            }
        }
        parts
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
pub(super) const PART_SURE: f32 = 0.3;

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

/// Puts what the model read of one end into the row measured by it ([`super::finish_read`]). Keep reliable attacks and bar
/// alignment from the full scan when the cut agrees. Mark the end checked even without a
/// usable grid. Returns whether the new grid was adopted.
pub(super) fn merge(row: &mut TrackAnalysis, end: MixEnd, read: &EndRead) -> bool {
    let partial = row.silence_end_ms.saturating_sub(row.silence_start_ms) > READ_MS;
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
    let enough = read.has_beats();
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
    /// Samples at the end for the voices and instruments only.
    pub coda: usize,
    pub x: Vec<f32>,
}

/// The rate the model reads at, near which [`Ends`] keeps its samples.
const MODEL_RATE: f64 = 22_050.0;

/// The first and last [`ENDS_MS`] of a song as it is decoded, mono, decimated by averaging to about 22 kHz: 8 MB for
/// each end. The first is let go of once the last needs its room, if by then it is known what the model reads of it.
pub struct Ends {
    /// Samples averaged into one.
    k: usize,
    rate: u32,
    /// The last `end_len` samples, a ring once full.
    samples: Vec<f32>,
    opening: Opening,
    /// Where the music heard so far starts and ends, ms, told as the opening is about to be written over.
    music: Option<(i64, i64)>,
    end_len: usize,
    at: usize,
    /// Decimated samples so far, including those overwritten.
    total: u64,
    sum: f32,
    summed: usize,
}

/// The first `end_len` samples of a song.
enum Opening {
    /// Not written over yet: `Ends::samples` start with them.
    There,
    Kept(Vec<f32>),
    /// Done with: this is what the model reads of them.
    #[cfg(feature = "neural-beats")]
    Heard(Sound),
}

impl Ends {
    pub fn new(rate: u32) -> Ends {
        let k = ((rate as f64 / MODEL_RATE).round() as usize).max(1);
        let rate = (rate as usize / k) as u32;
        let len = (ENDS_MS as u64 * rate as u64 / 1000) as usize;
        Ends { k, rate, samples: Vec::with_capacity(len), opening: Opening::There, music: None, end_len: len, at: 0, total: 0, sum: 0.0, summed: 0 }
    }

    /// The rate the samples are kept at.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// [`Ends::feed`] beside the analyser, which knows where the `music` so far starts and ends, ms.
    pub fn feed_beside(&mut self, x: &[f32], channels: usize, music: impl FnOnce() -> (i64, i64)) {
        let more = x.len() / channels.max(1) / self.k + 1;
        if matches!(self.opening, Opening::There) && self.samples.len() + more > self.end_len {
            self.music = Some(music());
        }
        self.feed(x, channels);
    }

    /// Interleaved samples of `channels` channels.
    pub fn feed(&mut self, mut x: &[f32], channels: usize) {
        let ch = channels.max(1);
        let stride = ch * self.k;
        let scale = 1.0 / stride as f32;

        // Finish a group split across buffers before averaging whole groups in batches.
        let missing = (self.k - self.summed) * ch;
        if self.summed != 0 && x.len() >= missing {
            for frame in x[..missing].chunks_exact(ch) {
                self.sum += frame.iter().sum::<f32>();
            }
            self.store(std::iter::once(self.sum * scale));
            (self.sum, self.summed) = (0.0, 0);
            x = &x[missing..];
        }

        // Sum channels within each frame first, then frames from +0.0, just like a split group.
        let (whole, rest) = x.split_at(x.len() / stride * stride);
        match ch {
            1 => self.average(whole.as_chunks::<1>().0, scale),
            2 => self.average(whole.as_chunks::<2>().0, scale),
            _ if self.k == 2 => self.store(whole.chunks_exact(stride).map(|g| {
                let (a, b) = g.split_at(ch);
                (0.0 + a.iter().sum::<f32>() + b.iter().sum::<f32>()) * scale
            })),
            _ => self.store(whole.chunks_exact(stride).map(|g| {
                g.chunks_exact(ch).fold(0.0, |v, frame| v + frame.iter().sum::<f32>()) * scale
            })),
        }
        for frame in rest.chunks_exact(ch) {
            self.sum += frame.iter().sum::<f32>();
            self.summed += 1;
        }
    }

    // Fixed frame sizes let the compiler vectorize the common mono and stereo cases.
    fn average<const C: usize>(&mut self, frames: &[[f32; C]], scale: f32) {
        let mean = |g: &[[f32; C]]| g.iter().fold(0.0, |v, frame| v + frame.iter().sum::<f32>()) * scale;
        match self.k {
            1 => self.store(frames.as_chunks::<1>().0.iter().map(|g| mean(g))),
            2 => self.store(frames.as_chunks::<2>().0.iter().map(|g| mean(g))),
            4 => self.store(frames.as_chunks::<4>().0.iter().map(|g| mean(g))),
            k => self.store(frames.chunks_exact(k).map(mean)),
        }
    }

    fn store(&mut self, mut values: impl ExactSizeIterator<Item = f32>) {
        self.total += values.len() as u64;
        let free = self.end_len - self.samples.len();
        self.samples.extend(values.by_ref().take(free));
        if values.len() != 0 && matches!(self.opening, Opening::There) {
            self.opening = self.keep_opening();
        }
        while self.end_len != 0 && values.len() != 0 {
            let n = values.len().min(self.end_len - self.at);
            for (slot, v) in self.samples[self.at..].iter_mut().zip(values.by_ref().take(n)) {
                *slot = v;
            }
            self.at = (self.at + n) % self.end_len;
        }
    }

    /// What is kept of the opening, about to be written over. The end of the song can no longer change what is read of
    /// it once there is music up to where the reading stops: where the music starts is told by its first loud moment.
    fn keep_opening(&self) -> Opening {
        #[cfg(feature = "neural-beats")]
        if let Some((start, end)) = self.music {
            let limit = self.samples.len() as i64 * 1000 / i64::from(self.rate.max(1));
            let row = TrackAnalysis { silence_start_ms: start, silence_end_ms: end, ..Default::default() };
            if end > start && end >= (start + READ_MS).min(limit) {
                let heard = Self::cut_of(&self.samples, 0, self.rate, &row, MixEnd::Intro).and_then(|(from, _, x)| Sound::of(x, self.rate, from));
                if let Some(sound) = heard {
                    return Opening::Heard(sound);
                }
            }
        }
        Opening::Kept(self.samples.clone())
    }

    /// The song's first samples; they start at 0 ms. None once they are done with.
    pub fn head(&self) -> &[f32] {
        match &self.opening {
            Opening::There => &self.samples,
            Opening::Kept(x) => x,
            #[cfg(feature = "neural-beats")]
            Opening::Heard(_) => &[],
        }
    }

    /// The song's last samples, oldest first, and their start in ms. Reorders the ring: call when the song is done.
    pub fn tail(&mut self) -> (&[f32], i64) {
        self.samples.rotate_left(self.at);
        self.at = 0;
        let start_ms = ((self.total - self.samples.len() as u64) * 1000 / self.rate.max(1) as u64) as i64;
        (&self.samples, start_ms)
    }

    /// Leave the grid on the last steady bars. A singer can come back
    /// after the drums stop, where repeating the last bar's levels would
    /// invent a band under the line or miss it altogether.
    fn cut(&mut self, row: &TrackAnalysis, end: MixEnd) -> Option<(i64, usize, &[f32])> {
        let rate = self.rate;
        let (x, start) = match end {
            MixEnd::Intro => (self.head(), 0),
            MixEnd::Outro => self.tail(),
        };
        Self::cut_of(x, start, rate, row, end)
    }

    /// [`Ends::cut`] of the samples `x`, which start `start` ms into the song.
    fn cut_of<'x>(x: &'x [f32], start: i64, rate: u32, row: &TrackAnalysis, end: MixEnd) -> Option<(i64, usize, &'x [f32])> {
        let rate = i64::from(rate.max(1));
        let limit = start + x.len() as i64 * 1000 / rate;
        let (from, to) = window(row, end, (start, limit))?;
        let at = |ms: i64| ((ms - start) * rate / 1000).clamp(0, x.len() as i64) as usize;
        let stop = row.silence_end_ms.min(limit);
        let until = if end == MixEnd::Outro && CODA_MS.contains(&(stop - to)) { stop } else { to };
        Some((from, at(until) - at(to), &x[at(from)..at(until)]))
    }

    /// The ends of `row`'s song the model has yet to look at, cut out for a reader that runs elsewhere.
    pub fn cuts(&mut self, row: &TrackAnalysis) -> Vec<Cut> {
        let rate = self.rate.max(1);
        [MixEnd::Intro, MixEnd::Outro].into_iter().filter(|&end| needs_end(row, end)).filter_map(|end| {
            let (from_ms, coda, x) = self.cut(row, end)?;
            Some(Cut { end, from_ms, rate, coda, x: x.to_vec() })
        }).collect()
    }

    /// All the model needs of the ends of `row`'s song, for the samples: a fifth of them. On short songs the two cuts
    /// can be identical.
    #[cfg(feature = "neural-beats")]
    pub fn listen(mut self, row: &TrackAnalysis) -> Sounds {
        let rate = self.rate.max(1);
        let same = self.total <= self.end_len as u64 && needs_end(row, MixEnd::Outro) && {
            let have = (0, self.total as i64 * 1000 / i64::from(rate));
            window(row, MixEnd::Intro, have) == window(row, MixEnd::Outro, have)
        };
        let intro = match std::mem::replace(&mut self.opening, Opening::There) {
            Opening::Heard(sound) => Some(sound),
            opening => {
                self.opening = opening;
                self.cut(row, MixEnd::Intro).and_then(|(from, _, x)| Sound::of(x, rate, from))
            }
        };
        // Gone before the closing takes more.
        self.opening = Opening::There;
        let (closing, coda) = self.cut(row, MixEnd::Outro).map_or((None, None), |(from, coda, x)| {
            let sound = if same { None } else { Sound::of(&x[..x.len() - coda], rate, from) };
            (sound, coda_of(x, rate, coda))
        });
        Sounds { intro, closing, coda, same }
    }

    #[cfg(not(feature = "neural-beats"))]
    pub fn listen(self, _: &TrackAnalysis) -> Sounds {
        Sounds
    }
}

/// What the model hears of both ends of a song, kept until it reads them.
#[cfg(feature = "neural-beats")]
#[cfg_attr(test, derive(PartialEq))]
pub struct Sounds {
    intro: Option<Sound>,
    /// None where it is the `same` as the intro.
    closing: Option<Sound>,
    coda: Option<Vec<super::neural::Bands>>,
    same: bool,
}

#[cfg(not(feature = "neural-beats"))]
pub struct Sounds;

/// A song waiting behind the next mix. Only the spectra are large. Keep
/// their exact float bits in a temporary file until the model needs them.
#[cfg(feature = "neural-beats")]
pub struct KeptSounds {
    sounds: Sounds,
    saved: Option<(std::fs::File, [usize; 3])>,
}

#[cfg(feature = "neural-beats")]
impl KeptSounds {
    pub fn read(mut self) -> std::io::Result<Sounds> {
        use std::io::Read;
        if let Some((mut file, lengths)) = self.saved {
            for (spectrum, n) in self.sounds.spectra().into_iter().zip(lengths) {
                if let Some(rows) = spectrum {
                    rows.resize(n, [0.; super::mel::MELS]);
                    file.read_exact(bytemuck::cast_slice_mut(rows.as_flattened_mut()))?;
                }
            }
        }
        Ok(self.sounds)
    }
}

#[cfg(feature = "neural-beats")]
impl Sounds {
    fn spectra(&mut self) -> [Option<&mut Vec<super::neural::Bands>>; 3] {
        [self.intro.as_mut().map(|s| &mut s.spectrum), self.closing.as_mut().map(|s| &mut s.spectrum), self.coda.as_mut()]
    }

    /// Keep the in-memory copy if the cache cannot hold the entire song.
    pub fn keep(mut self, file: Option<std::fs::File>) -> KeptSounds {
        use std::io::{Seek, Write};
        let saved = file.and_then(|mut file| {
            for rows in self.spectra().into_iter().flatten() {
                file.write_all(bytemuck::cast_slice(rows.as_flattened())).ok()?;
            }
            file.rewind().ok()?;
            let lengths = self.spectra().map(|rows| rows.map_or(0, |v| std::mem::take(v).len()));
            Some((file, lengths))
        });
        KeptSounds { sounds: self, saved }
    }

    /// Read each end on demand. The network runs once where both are the same, still fitting a grid at each end.
    pub fn reader(self, model: &super::neural::RhythmModel) -> impl FnMut(MixEnd) -> EndRead + '_ {
        let Sounds { mut intro, closing, coda, same } = self;
        let mut outro = None;
        move |end| match end {
            MixEnd::Intro => {
                let Some(sound) = &intro else { return EndRead::default() };
                let (read, other) = read_window(model, sound, end, same);
                outro = other;
                if !same {
                    intro = None;
                }
                read
            }
            MixEnd::Outro => {
                let sound = if same { &intro } else { &closing };
                let read = outro.take().or_else(|| Some(read_window(model, sound.as_ref()?, end, false).0));
                with_coda(model, read.unwrap_or_default(), coda.as_deref())
            }
        }
    }
}

/// All the model and its grid need of a cut but its coda.
#[cfg(feature = "neural-beats")]
#[cfg_attr(test, derive(PartialEq))]
struct Sound {
    from_ms: i64,
    seconds: f64,
    spectrum: Vec<super::neural::Bands>,
    /// The attacks its beats are moved onto, and what a run's beats are checked against: how strong they are, how many
    /// a second, and the first one's time in the cut.
    onset: Vec<f32>,
    fps: f64,
    t0: f64,
}

#[cfg(feature = "neural-beats")]
impl Sound {
    /// Of samples from `from_ms` into the song.
    fn of(x: &[f32], rate: u32, from_ms: i64) -> Option<Self> {
        if x.is_empty() || rate < super::neural::FPS as u32 { return None; }
        let (onset, fps, t0) = super::analysis::Analyzer::onsets(rate, x);
        Some(Self { from_ms, seconds: x.len() as f64 / rate as f64, spectrum: super::neural::spectrum(x, rate), onset, fps, t0 })
    }
}

/// The spectrum of the last `coda` samples and of [`LEAD_IN_MS`] before them; None without a coda.
#[cfg(feature = "neural-beats")]
fn coda_of(x: &[f32], rate: u32, coda: usize) -> Option<Vec<super::neural::Bands>> {
    let lead = (LEAD_IN_MS * i64::from(rate) / 1000) as usize;
    let start = x.len().checked_sub(coda + lead).filter(|_| coda > 0 && rate >= super::neural::FPS as u32)?;
    Some(super::neural::spectrum(&x[start..], rate))
}

#[cfg(feature = "neural-beats")]
fn with_coda(model: &super::neural::RhythmModel, mut heard: EndRead, coda: Option<&[super::neural::Bands]>) -> EndRead {
    if let Some(coda) = coda.filter(|_| !heard.shares.is_empty()) {
        model.hear_coda(coda, (LEAD_IN_MS / Parts::STEP_MS) as usize, &mut heard);
    }
    heard
}

/// Read one end of a song. The mono samples in `x` start `from_ms` into the file.
/// Keep beats over the full cut and fit a grid to the [`GRID_MS`] next to the mix.
#[cfg(feature = "neural-beats")]
pub fn read(model: &super::neural::RhythmModel, x: &[f32], rate: u32, end: MixEnd, from_ms: i64) -> EndRead {
    read_with_coda(model, x, rate, end, from_ms, 0)
}

/// Read a [`Cut`] sent to another worker, including its optional coda.
#[cfg(feature = "neural-beats")]
pub fn read_with_coda(model: &super::neural::RhythmModel, x: &[f32], rate: u32, end: MixEnd, from_ms: i64, coda: usize) -> EndRead {
    let Some(split) = x.len().checked_sub(coda) else { return EndRead::default() };
    let Some(sound) = Sound::of(&x[..split], rate, from_ms) else { return EndRead::default() };
    let coda = coda_of(x, rate, coda).filter(|_| end == MixEnd::Outro);
    with_coda(model, read_window(model, &sound, end, false).0, coda.as_deref())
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
    gaps.sort_unstable_by(f64::total_cmp);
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
    bars.sort_unstable_by(f64::total_cmp);
    (out, bars)
}

/// Sometimes only the pulse changes count. When the same bar spans two,
/// four or eight measured attacks, follow the four-count passage if it
/// covers most of the music. Keep the actual bar starts, including pickups.
#[cfg(any(test, feature = "neural-beats"))]
fn steady_bars(beats: &[f64], bars: &[f64], edge: f64) -> Option<Vec<f64>> {
    if bars.len() < 6 { return None; }
    let bar = (bars.last()? - bars[0]) / (bars.len() - 1) as f64;
    let count = bar / edge;
    if !((count - 2.).abs() < 0.2 || (count - 8.).abs() < 0.8)
        || bars.windows(2).any(|w| ((w[1] - w[0]) / bar - 1.).abs() > 0.1) { return None; }
    let beat = bar / 4.;
    let held = beats.windows(2).map(|w| w[1] - w[0]).filter(|gap| (gap / beat - 1.).abs() <= 0.1).sum::<f64>();
    if held < (beats.last()? - beats[0]) * 2. / 3. { return None; }
    // A pickup can begin on the second eighth. Count from a measured
    // downbeat so deleting alternate attacks never shifts the phase.
    let mut out = Vec::with_capacity(beats.len());
    let mut previous = None;
    for &t in beats {
        let i = bars.partition_point(|&b| b <= t);
        let anchor = bars[i.saturating_sub(1)];
        let phase = (t - anchor) / beat;
        let offset = (phase - phase.round()).abs();
        if offset > 0.35 { continue; }
        if offset > 0.15 { return None; }
        if let Some(last) = previous {
            let ratio = (t - last) / beat;
            if (1.8..=2.2).contains(&ratio) {
                out.push((last + t) / 2.);
            } else if !(0.8..=1.2).contains(&ratio) { return None; }
        }
        out.push(t);
        previous = Some(t);
    }
    Some(out)
}

/// The model may count a guitar's opening at half the band's beat, or an ending at twice it. One count all through, the
/// one nearest the mix unless the bars span a change of count: every other beat at twice the tempo left out, one put
/// between two of a stretch at half. Beats, and those of them that start a bar, seconds.
#[cfg(any(test, feature = "neural-beats"))]
fn one_count(beats: Vec<f64>, downbeats: Vec<f64>, end: MixEnd) -> (Vec<f64>, Vec<f64>) {
    let median = |x: &[f64]| {
        let mut gaps: Vec<f64> = x.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        gaps.sort_unstable_by(f64::total_cmp);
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
    if let Some(steady) = steady_bars(&beats, &downbeats, beat) {
        return (steady, downbeats);
    }
    // From the edge inwards, so on a mirrored clock for an ending.
    let sign = if end == MixEnd::Intro { 1.0 } else { -1.0 };
    let mut from: Vec<f64> = beats.iter().map(|t| t * sign).collect();
    from.sort_unstable_by(f64::total_cmp);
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
fn read_window(model: &super::neural::RhythmModel, sound: &Sound, end: MixEnd, both: bool) -> (EndRead, Option<EndRead>) {
    let &Sound { from_ms, seconds: span, ref onset, fps, t0, .. } = sound;
    let (mut t, whole) = model.track_end(&sound.spectrum, end);
    (t.beats, t.downbeats) = back_on_the_beat(std::mem::take(&mut t.beats), std::mem::take(&mut t.downbeats));
    (t.beats, t.downbeats) = one_count(std::mem::take(&mut t.beats), std::mem::take(&mut t.downbeats), end);
    t.downbeats = whole_bars(&t.beats, std::mem::take(&mut t.downbeats));
    // To track time before the grid is fitted.
    let from_s = from_ms as f64 / 1000.0;
    t.beats.iter_mut().chain(t.downbeats.iter_mut()).for_each(|v| *v += from_s);
    let beats: Vec<_> = super::refine(&t.beats, onset, fps, t0 + from_s)
        .into_iter()
        .zip(&t.beats)
        .map(|((at, sure), b)| Beat { at_ms: (at * 1000.0).round() as i64, downbeat: t.downbeats.iter().any(|d| (d - b).abs() < 1e-6), sure })
        .collect();
    let heard = |g: &super::neural::NeuralGrid| {
        g.span_s.is_some_and(|(a, b)| super::tempo::on_beat(onset, fps, t0 + from_s, 60.0 / g.bpm, g.offset_s, (a, b)) >= super::tempo::RUN_MIN_ON_BEAT)
    };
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
    use crate::types::BarProfile;

    #[cfg(feature = "neural-beats")]
    #[test]
    fn waiting_spectra_keep_every_bit_and_survive_a_failed_write() {
        let dir = nori_testdir::TempDir::new("waiting-spectra");
        let path = dir.path().join("ends");
        let cut = |n, start| Sound {
            from_ms: start, seconds: 1., onset: vec![], fps: 0., t0: 0.,
            spectrum: vec![[start as f32; super::super::mel::MELS]; n],
        };
        let song = || Sounds {
            intro: Some(cut(5, 0)), closing: Some(cut(3, 5000)), same: false,
            coda: Some(vec![std::array::from_fn(|i| f32::from_bits(0x8000_0000 + i as u32))]),
        };
        let file = std::fs::File::options().create_new(true).read(true).write(true).open(&path).unwrap();
        let mut held = song().keep(Some(file));
        assert!(held.sounds.spectra().into_iter().flatten().all(|v| v.capacity() == 0));
        let restored = held.read().unwrap();
        assert!(restored == song());
        assert_eq!(restored.coda.unwrap()[0][0].to_bits(), (-0.0f32).to_bits());
        let unwritable = std::fs::File::open(&path).unwrap();
        assert!(song().keep(Some(unwritable)).read().unwrap() == song());
        let file = std::fs::File::options().read(true).write(true).open(&path).unwrap();
        let held = song().keep(Some(file));
        std::fs::File::create(path).unwrap();
        assert!(held.read().is_err());
    }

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
        // A 58-second read from the first sound and another up to the last.
        let hz = rate as usize;
        for (cut, end, start_ms, first) in [(&cuts[0], MixEnd::Intro, 500, hz / 2), (&cuts[1], MixEnd::Outro, 30_000, 30 * hz)] {
            assert_eq!((cut.end, cut.from_ms, cut.rate, cut.coda), (end, start_ms, rate, 0));
            assert!(cut.x == song[first..first + 58 * hz], "{end:?} must contain the original samples in order");
        }
        let half = TrackAnalysis { intro_grid_source: GRID_CHECKED, ..row };
        let remaining = ends.cuts(&half);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].end, MixEnd::Outro);
    }

    /// The opening is done with as the song goes on, and the model hears the same as of the samples of both ends.
    #[cfg(feature = "neural-beats")]
    #[test]
    fn an_opening_let_go_of_sounds_the_same() {
        use crate::automix::{analysis::Analyzer, finish};
        const RATE: usize = 22_050;
        // Lengths of silence and music in turn, seconds, and whether the opening is known when its room is needed.
        for (parts, early) in [
            (&[0, 200][..], true),
            (&[7, 150], true),
            (&[0, 91], true),
            // Music that stops early may go on or not: only the end tells.
            (&[3, 40, 60, 50], false),
            (&[40, 100], true),
            (&[95, 80], false),
            (&[1, 60], false),
        ] {
            let (mut song, mut noise) = (Vec::new(), 7_u32);
            for (k, secs) in parts.iter().enumerate() {
                song.extend((0..secs * RATE + 777).map(|i| {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let beat = if i % 11_025 < 900 { 0.5 } else { 0.05 };
                    if k % 2 == 1 { noise as i32 as f32 / 2e9 * beat } else { 0.0 }
                }));
            }
            let mut analyser = Analyzer::new(RATE as u32, 0);
            let [mut ends, mut plain] = [Ends::new(RATE as u32), Ends::new(RATE as u32)];
            for x in song.chunks(4_001) {
                analyser.feed(x);
                ends.feed_beside(x, 1, || analyser.music_ms());
                plain.feed(x, 1);
            }
            assert_eq!(matches!(ends.opening, Opening::Heard(_)), early, "{parts:?}");
            assert!(ends.samples.capacity() <= ends.end_len);
            let row = finish("s", &analyser.take_features()).track;
            let intro = plain.cut(&row, MixEnd::Intro).map(|(from, _, x)| Sound::of(x, RATE as u32, from).unwrap());
            let [ends, plain] = [ends, plain].map(|e| e.listen(&row));
            assert!(ends.same || ends.intro == intro, "{parts:?}");
            assert!(ends == plain, "{parts:?}");
        }
    }

    #[test]
    fn a_breakdown_gets_one_bounded_read_after_the_grid() {
        let rate = 24_000;
        let mut ends = Ends::new(rate);
        ends.feed(&vec![0.0; 90 * rate as usize], 1);
        let cut = |ends: &mut Ends, left: i64| {
            let row = TrackAnalysis { silence_end_ms: 88_000, exit_ms: 88_000 - left, ..TrackAnalysis::default() };
            let (start, coda, samples) = ends.cut(&row, MixEnd::Outro).unwrap();
            assert_eq!(start, 30_000 - left);
            assert_eq!(samples.len() - coda, 58 * rate as usize);
            coda
        };
        assert_eq!(cut(&mut ends, 500), 0);
        assert_eq!(cut(&mut ends, 8_000), 8 * rate as usize);
        assert_eq!(cut(&mut ends, 28_000), 28 * rate as usize);
        assert_eq!(cut(&mut ends, 29_000), 0);
    }

    fn grid_only(grid: Option<EndGrid>) -> EndRead {
        EndRead { grid, ..EndRead::default() }
    }

    /// The model's beats replace an end's when it read enough of them.
    #[test]
    fn the_models_beats_are_kept() {
        let beats: Vec<Beat> = (0..12).map(|i| Beat { at_ms: 1_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        let mut r = row();
        merge(&mut r, MixEnd::Intro, &EndRead { beats: beats.clone(), ..EndRead::default() });
        merge(&mut r, MixEnd::Outro, &EndRead { beats: beats[..4].to_vec(), ..EndRead::default() });
        assert_eq!((&r.intro_beats, r.outro_beats.is_empty()), (&beats, true), "too few beats change nothing");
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
        assert_eq!(bars, right.iter().step_by(4).copied().collect::<Vec<_>>());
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
        // Both grids start at one second. The 48 fast beats make 24 slow
        // beats, or the 20 slow beats make 40 fast ones, with four per bar.
        let check = |times: &[f64], count: usize, gap: f64| {
            assert_eq!(times.len(), count, "{times:?}");
            assert!((times[0] - 1.0).abs() < 1e-9, "{times:?}");
            assert!(times.windows(2).all(|w| (w[1] - w[0] - gap).abs() < 1e-6), "{times:?}");
        };
        let (b, d) = one_count(beats.clone(), downbeats.clone(), MixEnd::Intro);
        check(&b, 44, 2.0 / 3.0);
        check(&d, 11, 8.0 / 3.0);
        let (b, d) = one_count(beats, downbeats, MixEnd::Outro);
        check(&b, 88, 1.0 / 3.0);
        check(&d, 22, 4.0 / 3.0);
        // A tempo that only drifts is left alone.
        let drifts: Vec<f64> = (0..60).scan(0.0, |t, i| { *t += 0.5 + i as f64 * 0.002; Some(*t) }).collect();
        assert_eq!(one_count(drifts.clone(), vec![drifts[0]], MixEnd::Intro), (drifts.clone(), vec![drifts[0]]));
    }

    #[test]
    fn a_steady_bar_keeps_the_count_through_a_sparse_intro_and_busy_ending() {
        let full: Vec<_> = (0..=96).map(|i| i as f64 * 0.4).collect();
        let bars: Vec<_> = full.iter().step_by(4).copied().collect();
        let mut heard: Vec<_> = full.iter().enumerate().filter(|(i, _)| *i >= 16 || i % 2 == 0)
            .map(|(_, t)| *t).collect();
        heard.extend((0..8).map(|i| full[88 + i] + 0.2));
        heard.push(full[96] + 0.2);
        heard.sort_unstable_by(f64::total_cmp);
        for end in [MixEnd::Intro, MixEnd::Outro] {
            let (times, down) = one_count(heard.clone(), bars.clone(), end);
            assert_eq!(down, bars);
            assert_eq!(times.len(), full.len());
            assert!(times.iter().zip(&full).all(|(a, b)| (a - b).abs() < 1e-6));
        }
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
    fn the_tail_can_wrap_and_keep_growing_after_a_read() {
        let len = (ENDS_MS / 1000) as usize;
        let x: Vec<_> = (0..5 * len).map(|i| i as f32).collect();
        let mut ends = Ends::new(1);
        let mut at = 0;
        for stop in [len + 1, 4 * len + 7, 4 * len + 7, x.len()] {
            ends.feed(&x[at..stop], 1);
            let start = stop - len;
            assert_eq!(ends.tail(), (&x[start..stop], start as i64 * 1000));
            assert_eq!(ends.head(), &x[..len]);
            at = stop;
        }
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

    #[test]
    fn a_pickup_is_measured_on_the_clock_of_the_audio_block() {
        let mut read = EndRead { voice: Parts { from_ms: 23, ..Parts::default() }, shares: vec![[255; 4]; 10], ..EndRead::default() };
        read.shares[2][0] = 0; // 90 ms into the read
        read.shares[5][3] = 0; // 210 ms into the read
        // The five readings in each block have weights 10, 50, 90, 70, 30.
        let levels = read.levels(&[20, 20], 23);
        assert_eq!(&levels[..2], &[29, 255]);
        assert_eq!(&levels[6..], &[255, 48]);
        // The tail can start between predictions or right on one.
        assert_eq!(read.levels(&[20], 33), [30, 255, 255, 255]);
        assert_eq!(read.levels(&[20], 63), [34, 255, 255, 38]);
    }
}
