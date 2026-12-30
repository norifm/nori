//! AutoMix: DJ-style transitions.
//!
//! - `analysis`, `tempo`, `structure`, `loudness`: one streamed pass over a track's PCM gives a `TrackAnalysis`.
//! - `neural` (with `neural-beats`): the rhythm model, which reads each end. `lead`: what that tells of the whole song,
//!   which is then measured again by it. `beats` puts the readings into the analysis.
//! - `plan`: two analyses and the settings to a `TransitionPlan`; `curve`: an end's beats as a tempo curve for it;
//!   `phrase`: where an end's phrases start.
//! - `mixer`, `stretch`, `resample`: per-buffer rendering of a plan; `frames`, `drums`, `solo`: the incoming song's drums
//!   or its singer held back for it.
//! - `sung`: the letters the letter model (`neural`) hears in a song, which lyrics are timed by.
//! - `vocal`: the vocal activity curve synced lyrics are checked against.
//! - `synth`, `eval` (tests and `synth`): synthetic songs the analysis and plans are scored on.

pub mod analysis;
pub mod beats;
mod contour;
mod curve;
mod drums;
pub mod flow;
mod frames;
mod lead;
pub mod loudness;
#[cfg(any(test, feature = "neural-beats"))]
mod mel;
pub mod mixer;
#[cfg(all(target_arch = "aarch64", any(test, feature = "voice-mute")))]
mod narrow;
mod noise;
mod phrase;
#[cfg(any(test, feature = "neural-beats"))]
pub mod neural;
pub mod plan;
pub mod resample;
#[cfg(any(test, feature = "voice-mute"))]
pub mod solo;
pub mod stretch;
pub mod structure;
pub mod sung;
pub mod tempo;
mod trust;
pub mod vocal;

#[cfg(any(test, feature = "synth"))]
pub mod synth;
#[cfg(any(test, feature = "synth"))]
pub mod eval;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod plan_fuzz;

use crate::types::{BarProfile, Beat, TrackAnalysis, VocalSpan};
#[cfg(any(test, feature = "synth"))]
use analysis::Analyzer;
use analysis::Features;

impl VocalSpan {
    /// Combine overlapping words and gaps too short to exchange singers.
    pub fn merge(spans: &mut Vec<Self>) {
        spans.retain(|s| s.start_ms < s.end_ms);
        spans.sort_unstable_by_key(|s| s.start_ms);
        spans.dedup_by(|next, prev| {
            if next.start_ms <= prev.end_ms.saturating_add(100) {
                prev.end_ms = prev.end_ms.max(next.end_ms);
                true
            } else {
                false
            }
        });
    }
}

/// A start-only source leaves the release of each phrase to the recording.
pub enum VocalPhrases {
    Timed(Vec<VocalSpan>),
    LineStarts(Vec<VocalSpan>),
}

impl VocalPhrases {
    pub fn spans(&self) -> &[VocalSpan] {
        match self {
            Self::Timed(v) | Self::LineStarts(v) => v,
        }
    }
}

impl TrackAnalysis {
    /// Overlay checked lead phrases on a measured song. One continuous span, including
    /// older first/last pairs and LRC lines that run together, gives only the endpoints.
    pub fn apply_vocals(&mut self, phrases: VocalPhrases) {
        let estimated = matches!(phrases, VocalPhrases::LineStarts(_));
        let (VocalPhrases::Timed(mut spans) | VocalPhrases::LineStarts(mut spans)) = phrases;
        if spans.iter().any(|s| s.start_ms >= s.end_ms) || spans.windows(2).any(|p| p[0].end_ms > p[1].start_ms) {
            return;
        }
        // Keep a nearby pickup or a held ending when the source times only starts.
        // A voice much further away may belong to another section of the recording.
        if estimated && self.vocal_end_ms > self.vocal_start_ms {
            if let Some(first) = spans.first_mut() {
                if (1..=2_000).contains(&first.start_ms.saturating_sub(self.vocal_start_ms)) {
                    first.start_ms = self.vocal_start_ms;
                }
            }
            if let Some(last) = spans.last_mut() {
                if (1..=5_000).contains(&self.vocal_end_ms.saturating_sub(last.end_ms)) {
                    last.end_ms = self.vocal_end_ms;
                    // A long last line can outlive both the fixed LRC
                    // ending and the measured voice. Leave room for its
                    // release when the backing drops away a bar later.
                    let exit = self.exit_ms;
                    if (1..=4_000).contains(&exit.saturating_sub(last.end_ms)) {
                        let release = exit.saturating_add(500).min(self.mixramp_end_ms);
                        last.end_ms = last.end_ms.max(release);
                    }
                }
            }
        }
        let detail = spans.len() > 1;
        spans.retain(|s| s.start_ms < self.duration_ms && s.end_ms > 0);
        let Some(first) = spans.first_mut() else { return };
        first.start_ms = first.start_ms.max(0);
        self.vocal_start_ms = first.start_ms;
        if let Some(last) = spans.last_mut() {
            last.end_ms = last.end_ms.min(self.duration_ms);
            self.vocal_end_ms = last.end_ms;
        }
        self.vocals = if detail { spans } else { Vec::new() };
    }
}

/// Version 37 reads the beats, bars, grid and parts of each end with Nori's own rhythm model.
/// Version 38 adds how loud the middle, the highs and each part of the band are through both ends.
/// Version 39 measures the whole song by what that model heard at its ends.
/// Version 40 hears the instruments and singers past the last steady bars.
/// Version 41 retains local chords and returning phrases at the two ends.
pub const ANALYSIS_VERSION: i32 = 41;
/// Seconds of music at each end the intro and outro grids are measured over: dozens of beats, short enough that
/// a live band drifts a fraction of a beat.
pub(crate) const GRID_WINDOW_S: f64 = 40.0;
/// A silence inside the music at least this long is a gap (before a hidden track), not a rest.
const LONG_GAP_MS: i64 = 6_000;
/// Below these, cues are placed from the energy envelope instead of the grid.
const CUE_MIN_CONFIDENCE: f32 = 0.4;
const CUE_MIN_STABILITY: f32 = 0.5;

/// Mean of a per-frame `curve` over `[from_s, to_s)`; the whole track's when the window is under a second.
fn window_mean(curve: &[f32], fps: f64, t0: f64, from_s: f64, to_s: f64) -> f32 {
    if curve.is_empty() || !fps.is_finite() || fps <= 0.0 {
        return 0.0;
    }
    let idx = |t: f64| ((t - t0) * fps).round().max(0.0) as usize;
    let (mut a, mut b) = (idx(from_s).min(curve.len()), idx(to_s).min(curve.len()));
    // Too little to tell a level: the whole curve's. A bar is shorter than a second in a fast song in two or three.
    if (b.saturating_sub(a) as f64) < 0.2 * fps {
        (a, b) = (0, curve.len());
    }
    if b <= a {
        return 0.0;
    }
    curve[a..b].iter().sum::<f32>() / (b - a) as f32
}

#[cfg(test)]
#[test]
fn a_bar_shorter_than_a_second_has_its_own_level() {
    let curve: Vec<f32> = (0..500).map(|i| if i < 250 { 0.01 } else { 1.0 }).collect();
    assert!((window_mean(&curve, 50.0, 0.0, 1.0, 1.7) - 0.01).abs() < 1e-6);
    assert_eq!(window_mean(&curve, 50.0, 0.0, 1.0, 1.1), curve.iter().sum::<f32>() / 500.0);
}

/// A bar is still sung when its voice level is this share of the song's median bar. Set on real songs against a
/// separated vocal: loud bands keep the voice curve high between lines, so a stricter test ends the singing early,
/// which costs the last chorus; this one is rather late, over an instrumental outro.
const SUNG_SHARE: f32 = 0.7;
/// The voice curve level a sung song's loudest bar reaches: drums and chords stay under it (2 to 3.7 on the
/// synthetic songs), and every sung song of 89 real ones is over it (4.8 and up).
const SUNG_FLOOR: f32 = 4.0;

/// Where the singing of `music` starts and ends: on bars of `bar_s` counted from its start and back from its end,
/// the first of two bars in a row, and the last bar, whose level on the voice curve ([`vocal`]) is [`SUNG_SHARE`] of
/// the song's median bar; then, within a bar either side, its first and last word at that level ([`WORD_S`]). None
/// when no bar reaches [`SUNG_FLOOR`].
fn vocal_span(f: &Features, bar_s: f64, music: (f64, f64)) -> Option<(f64, f64)> {
    let level = |from: f64| voice_level(f, from, from + bar_s);
    let n = ((music.1 - music.0) / bar_s).floor() as usize;
    let back: Vec<f32> = (1..=n).map(|i| level(music.1 - i as f64 * bar_s)).collect();
    let sung = sung_level(&back)?;
    // Two short words a bar apart can each fall below the bar average. Require activity
    // on adjacent bars so a single shout in an instrumental opening stays separate.
    let e = vocal::CURVE_EVERY as f64;
    let (fps, t0) = (f.fps / e, f.t0 + (e - 1.0) / 2.0 / f.fps);
    let frame = |t: f64| ((t - t0) * fps).round().max(0.0) as usize;
    let sparse = |from: f64| {
        let at = |s| frame(s).min(f.voice_loudness.len());
        let center = &f.voice_loudness[at(from)..at(from + bar_s)];
        (center.is_empty() || center.iter().any(|&db| db >= -45.0)) && voice_share(f, from, from + bar_s, sung.max(SUNG_FLOOR)) >= 0.25
    };
    let last = back.iter().enumerate().position(|(i, &b)| {
        let from = music.1 - (i + 1) as f64 * bar_s;
        b >= sung || (i + 1 < n && sparse(from) && sparse(from - bar_s))
    })?;
    let end = music.1 - last as f64 * bar_s;
    let sung_at = |i: usize| {
        let from = music.0 + i as f64 * bar_s;
        level(from) >= sung || sparse(from)
    };
    let first = (0..n.saturating_sub(1)).find(|&i| sung_at(i) && sung_at(i + 1)).map_or(end - bar_s, |i| music.0 + i as f64 * bar_s);
    let first = first.min(end - bar_s).max(music.0);
    // To the words: a stretch of a word at the sung level.
    let word = |t: f64| {
        let (a, b) = (frame(t), frame(t + WORD_S));
        let v = f.voice.get(a.min(f.voice.len())..b.min(f.voice.len())).filter(|v| !v.is_empty());
        v.is_some_and(|v| v.iter().sum::<f32>() / v.len() as f32 >= sung)
    };
    // Moved only across the frames joining the sung bars, at most a bar: on past a bar line while still sung, or back
    // off unsung frames; never over a gap to a lone loud moment.
    let steps = (bar_s * fps).round() as usize;
    let step = |k: usize| k as f64 / fps;
    let last_on = |from: f64| (0..=steps).map(|k| from + step(k)).take_while(|&t| word(t)).last();
    // The singing ends after the last frame at the sung level in the last word.
    let end_in = |t: f64| (0..=(WORD_S * fps).round() as usize).map(|k| t + step(k)).rfind(|&u| f.voice.get(frame(u)).is_some_and(|v| *v >= sung)).map_or(t + WORD_S, |u| u + step(1));
    let last_word = match last_on(end - WORD_S) {
        Some(t) => end_in(t),
        None => (0..=steps).map(|k| end - WORD_S - step(k)).find(|&t| word(t)).map_or(end, end_in),
    };
    let first_word = match word(first) {
        true => (0..=steps).map(|k| first - step(k)).take_while(|&t| word(t)).last().unwrap_or(first),
        false => (0..=steps).map(|k| first + step(k)).find(|&t| word(t)).unwrap_or(first),
    };
    // A pickup or a final answer can have a rest on both sides. Require both a
    // pitched movement and a fresh rise in the center band to cross the rest.
    let width = (WORD_S * fps).round().max(1.0) as usize;
    let evidence = |t: f64| {
        let i = frame(t);
        let end = i.saturating_add(width);
        let movement = f.voice.get(i..end)?.iter().sum::<f32>() / width as f32;
        let level = f.voice_loudness.get(i..end)?.iter().sum::<f32>() / width as f32;
        Some((movement, level))
    };
    let phrase = |t: f64, distance: f64| {
        let Some((movement, level)) = evidence(t) else { return false };
        let i = frame(t);
        let before = &f.voice_loudness[i.saturating_sub(width)..i];
        let quiet = before.iter().sum::<f32>() / before.len().max(1) as f32;
        if level < -45.0 || level - quiet < 8.0 {
            return false;
        }
        // A distant pickup needs several syllables. On a quiet reply the vowel's
        // motion can follow the rise in level by a whole consonant.
        let opening = t < first_word;
        let sustained = word(t + WORD_S) && word(t + 2.0 * WORD_S);
        let strong = movement >= (1.25 * sung).max(SUNG_FLOOR);
        let reply = !opening && (movement >= 1.25 * sung || (movement >= 0.7 * sung && sustained));
        (strong || reply) && (distance < 1.5 * bar_s || sustained)
    };
    let pickup = (1..=steps * 4).rev().map(|k| first_word - step(k)).filter(|&t| t >= music.0).find(|&t| phrase(t, first_word - t));
    let reply = (1..=steps * 4).rev().map(|k| last_word + step(k)).filter(|&t| t < music.1).find(|&t| phrase(t, t - last_word));
    let last = reply.and_then(|t| last_on(t).or_else(|| last_on(t + WORD_S))).map_or(last_word, end_in);
    // A held vowel near the end can lose pitch motion before it goes quiet.
    // Follow at most one bar, stopping at the first breath.
    let held = |t: f64| evidence(t).is_some_and(|(movement, level)| movement >= 0.4 * sung && level >= -40.0);
    let release = (0..steps).map(|k| last + step(k)).take_while(|&t| held(t)).last().filter(|&t| {
        // A steady accompaniment can carry as much energy. Require a release
        // inside the recording before extending the note.
        evidence(t).zip(evidence(t + WORD_S)).is_some_and(|((_, on), (_, off))| on - off >= 8.0)
    });
    let end = release.map_or(last, |t| t + WORD_S).min(music.1);
    Some((pickup.unwrap_or(first_word).max(music.0).min(end), end))
}

/// A word on the voice curve, s: the singing's first and last are found to this.
const WORD_S: f64 = 0.3;

/// The mean of the voice curve over `[from_s, to_s)`.
fn voice_level(f: &Features, from_s: f64, to_s: f64) -> f32 {
    let e = vocal::CURVE_EVERY as f64;
    window_mean(&f.voice, f.fps / e, f.t0 + (e - 1.0) / 2.0 / f.fps, from_s, to_s)
}

/// Fraction of the voice frames in this interval that reach the song's singing threshold.
fn voice_share(f: &Features, from_s: f64, to_s: f64, level: f32) -> f32 {
    let every = vocal::CURVE_EVERY as f64;
    let (fps, t0) = (f.fps / every, f.t0 + (every - 1.0) / 2.0 / f.fps);
    let at = |s: f64| (((s - t0) * fps).round().max(0.0) as usize).min(f.voice.len());
    let part = &f.voice[at(from_s)..at(to_s)];
    part.iter().filter(|v| **v >= level).count() as f32 / part.len().max(1) as f32
}

/// The voice level a bar is sung at, from every bar's level: [`SUNG_SHARE`] of the median bar. None when no bar
/// reaches [`SUNG_FLOOR`].
fn sung_level(bars: &[f32]) -> Option<f32> {
    let mut sorted = bars.to_vec();
    sorted.sort_by(f32::total_cmp);
    if *sorted.last()? < SUNG_FLOOR {
        return None;
    }
    Some(SUNG_SHARE * *sorted.get(sorted.len() / 2)?)
}

/// Bars profiled at each end of a song.
const END_BARS: usize = 32;
/// Bars each side a bar's change is read over.
const CHANGE_SPAN: usize = 4;
/// A level or lows change this many dB counts as much as a full change of beat or singing.
const CHANGE_DB: f32 = 12.0;
/// Lows quieter than this are as good as gone.
const CHANGE_LOWS_DB: f32 = 24.0;
/// The summed change at which a bar reads 1, about the band giving way to pads: below it every change is a peak on
/// its own bar, not a plateau.
const CHANGE_FULL: f32 = 4.5;
/// Without a grid an end is profiled in blocks this long, seconds.
const BLOCK_S: f64 = 2.0;
/// A beat pulses when its onset is this share of the song's strong onsets (its 90th percentile).
const PULSE_HIT: f32 = 0.5;

/// The first bar line at or after the music's start (`intro`), or that of the last bar with most of it before its end, s.
fn edge_bar(grid: &Grid, meter: i64, music: (f64, f64), intro: bool) -> f64 {
    let beat = 60.0 / grid.bpm;
    let off = grid.offset_ms / 1000.0;
    let phase = grid.downbeat_phase as i64;
    let n = if intro {
        let n = ((music.0 - off) / beat).ceil() as i64;
        n + (phase - n).rem_euclid(meter)
    } else {
        // Its last beat may ring out short, but not half of it.
        let n = ((music.1 - off) / beat + 0.25).ceil() as i64 - meter;
        let n = n - (n - phase).rem_euclid(meter);
        if off + (n as f64 + 0.5 * meter as f64) * beat > music.1 { n - meter } else { n }
    };
    off + n as f64 * beat
}

/// The bars at one end of the music: the first [`END_BARS`] from its start, or the last back from its end, on
/// `grid` (`meter` beats to the bar), else in [`BLOCK_S`] blocks. A bar's pulse is the share of its beats (on
/// `beat_s`) that hit at [`PULSE_HIT`] of `strong`; its voice the share of its voice curve at `sung` or over.
fn end_bars(f: &Features, grid: &Grid, meter: i64, music: (f64, f64), intro: bool, sung: Option<f32>, strong: f32) -> Vec<BarProfile> {
    let gridded = grid.bpm > 0.0 && grid.bpm.is_finite();
    let bar_s = if gridded { 60.0 / grid.bpm * meter as f64 } else { BLOCK_S };
    let first = if gridded {
        edge_bar(grid, meter, music, intro)
    } else if intro {
        music.0
    } else {
        music.1 - BLOCK_S
    };
    // A few bars further in than kept, for the change at the innermost ones and an opening's repeats.
    let starts = (0..END_BARS + CHANGE_SPAN.max(REPEAT_FAR)).map(|i| if intro { first + i as f64 * bar_s } else { first - i as f64 * bar_s });
    let song = (window_mean(&f.power, f.fps, f.t0, music.0, music.1) as f64).max(1e-12);
    let song_low = (window_mean(&f.low_power, f.fps, f.t0, music.0, music.1) as f64).max(1e-12);
    let db = |v: f32, of: f64| (10.0 * ((v as f64).max(1e-12) / of).log10()) as f32;
    let frame = |t: f64| ((t - f.t0) * f.fps).round();
    let mut bars: Vec<ProfiledBar> = starts
        .take_while(|&s| s >= music.0 - 0.5 * bar_s && s + 0.5 * bar_s <= music.1)
        .map(|s| {
            let e = s + bar_s;
            // Count exactly the beats in this bar. Converting its start
            // back to a floating grid index can lose the downbeat or
            // include the next one at the end of the bar.
            let beat = bar_s / meter.max(1) as f64;
            let pulse = if gridded && strong > 0.0 {
                let peak = |b: f64| {
                    let j = frame(b) as i64;
                    (j - 2..=j + 2).filter_map(|i| usize::try_from(i).ok().and_then(|i| f.onset.get(i))).fold(0f32, |m, v| m.max(*v))
                };
                let hits = (0..meter).filter(|&k| peak(s + k as f64 * beat) >= PULSE_HIT * strong).count();
                hits as f32 / meter.max(1) as f32
            } else {
                0.0
            };
            let voice_frames = sung.map_or(0.0, |level| voice_share(f, s, e, level));
            let mut bar = BarProfile {
                start_ms: (s * 1000.0).round() as i64,
                level_db: db(window_mean(&f.power, f.fps, f.t0, s, e), song),
                low_db: db(window_mean(&f.low_power, f.fps, f.t0, s, e), song_low),
                pulse,
                voice: voice_frames,
                change: 0.0,
                ..BarProfile::default()
            };
            let sounds: Vec<_> = (0..meter.max(1)).map(|k| beat_sound(f, s + k as f64 * beat, s + (k + 1) as f64 * beat)).collect();
            let notes = chroma_of(f, s, e);
            if gridded && bar.level_db >= -16.0 {
                bar.chord = contour::chord(&notes, &sounds);
            }
            (bar, notes, sounds)
        })
        .collect();
    if !intro {
        bars.reverse();
    }
    // How much the music changes as each bar starts: the bars after it against the bars before.
    let change: Vec<f32> = (0..bars.len())
        .map(|i| {
            let (before, after) = (&bars[i.saturating_sub(CHANGE_SPAN)..i], &bars[i..(i + CHANGE_SPAN).min(bars.len())]);
            if before.len() < 2 || after.len() < 2 {
                return 0.0;
            }
            let mean = |side: &[ProfiledBar], f: &dyn Fn(&ProfiledBar) -> f32| side.iter().map(f).sum::<f32>() / side.len() as f32;
            let chords: f32 = (0..12).map(|k| (mean(before, &|b| b.1[k]) - mean(after, &|b| b.1[k])).abs()).sum();
            let level = (mean(before, &|b| b.0.level_db) - mean(after, &|b| b.0.level_db)).abs() / CHANGE_DB;
            let lows = (mean(before, &|b| b.0.low_db.max(-CHANGE_LOWS_DB)) - mean(after, &|b| b.0.low_db.max(-CHANGE_LOWS_DB))).abs() / CHANGE_DB;
            let beat = (mean(before, &|b| b.0.pulse) - mean(after, &|b| b.0.pulse)).abs();
            let voice = (mean(before, &|b| b.0.voice) - mean(after, &|b| b.0.voice)).abs();
            ((chords + level + lows + beat + voice) / CHANGE_FULL).min(1.0)
        })
        .collect();
    let repeat = |i: usize, n: usize| bars.get(i + n).map(|later| alike(&bars[i].2, &later.2));
    let keep = bars.len().min(END_BARS);
    let from = if intro { 0 } else { bars.len() - keep };
    (from..from + keep).map(|i| BarProfile { change: change[i], repeat1: repeat(i, 1), repeat4: repeat(i, 4), repeat8: repeat(i, REPEAT_FAR), ..bars[i].0 }).collect()
}

/// A beat's sound: its pitch classes, its timbre (band levels, dB) and its level (dB).
struct BeatSound {
    chroma: [f32; 12],
    timbre: [f32; analysis::EDGE_BANDS],
    level_db: f32,
}

/// `[from_s, to_s)` of `f` as one beat's sound.
fn beat_sound(f: &Features, from_s: f64, to_s: f64) -> BeatSound {
    let at = |t: f64| (((t - f.t0) * f.fps).round().max(0.0) as usize).min(f.power.len());
    let (a, b) = (at(from_s), at(to_s).max(at(from_s) + 1).min(f.power.len()));
    let frames = b.saturating_sub(a).max(1) as f32;
    let timbre = core::array::from_fn(|k| f.timbre.get(a..b.min(f.timbre.len())).map_or(0.0, |t| t.iter().map(|x| analysis::Features::band_db(x[k])).sum::<f32>()) / frames);
    let power = f.power.get(a..b).map_or(0.0, |p| p.iter().sum::<f32>()) / frames;
    BeatSound { chroma: chroma_of(f, from_s, to_s), timbre, level_db: 10.0 * (power + 1e-12).log10() }
}

/// How alike two bars sound, beat by beat, 0..1: LoopMaker's chunk match (Shi and Mysore, CHI 2018), its harmony
/// (chroma cosine), timbre (the bands' shape, their overall level aside) and level weighed 1 : 0.6 : 0.2.
fn alike(x: &[BeatSound], y: &[BeatSound]) -> f32 {
    let beat = |p: &BeatSound, q: &BeatSound| {
        let norm = |c: &[f32; 12]| c.iter().map(|v| v * v).sum::<f32>().sqrt();
        let (np, nq) = (norm(&p.chroma), norm(&q.chroma));
        let harmony = if np > 0.0 && nq > 0.0 { p.chroma.iter().zip(&q.chroma).map(|(a, b)| a * b).sum::<f32>() / (np * nq) } else { (np == nq) as u8 as f32 };
        let d: Vec<f32> = p.timbre.iter().zip(&q.timbre).map(|(a, b)| a - b).collect();
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        let shape = (d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / d.len() as f32).sqrt();
        let timbre = (-shape / REPEAT_TIMBRE_DB).exp();
        let level = (-(p.level_db - q.level_db).abs() / REPEAT_LEVEL_DB).exp();
        (REPEAT_HARMONY * harmony + REPEAT_TIMBRE * timbre + REPEAT_LEVEL * level) / (REPEAT_HARMONY + REPEAT_TIMBRE + REPEAT_LEVEL)
    };
    let n = x.len().min(y.len()).max(1);
    x.iter().zip(y).map(|(p, q)| beat(p, q)).sum::<f32>() / n as f32
}

/// The farther repeat each end bar is measured for, bars (the nearer is 4): the loops the planner makes.
const REPEAT_FAR: usize = 8;
/// LoopMaker's weights of harmony, timbre and level.
const REPEAT_HARMONY: f32 = 1.0;
const REPEAT_TIMBRE: f32 = 0.6;
const REPEAT_LEVEL: f32 = 0.2;
/// A beat's timbre this far from another's, dB of band shape, or its level this far, is alike by 1/e.
const REPEAT_TIMBRE_DB: f32 = 6.0;
const REPEAT_LEVEL_DB: f32 = 3.0;

/// The music at each end whose beats are kept, seconds.
const END_BEATS_S: f64 = 60.0;
// Spacing accepted by the beat tracker, including where two reads meet.
const SHORTEST_BEAT_MS: i64 = 205;
const LONGEST_BEAT_MS: i64 = 1_750;
/// A beat moves onto an attack at most this far from where a tracker put it, seconds, weighed toward it over the
/// spread: a network's beats are right about which beat, not exactly when.
const REFINE_REACH_S: f64 = 0.04;
const REFINE_SPREAD_S: f64 = 0.02;
/// An attack a beat is sure of stands this many deviations (MAD) over the onsets of the second around it.
const REFINE_SURE_MADS: f32 = 3.0;

/// `beats` (seconds) each moved onto the attack it stands for in the onset curve (`onset` at `fps`, frame 0 at
/// `t0`): the strongest peak within [`REFINE_REACH_S`], weighed toward the beat, placed between frames by a parabola;
/// sure when it stands out of the onsets around it and hits at least [`PULSE_HIT`] as hard as the beats' usual
/// attack: a pad's slow swell peaks well after its note starts. The others move by the sure ones' median shift.
pub(crate) fn refine(beats: &[f64], onset: &[f32], fps: f64, t0: f64) -> Vec<(f64, bool)> {
    let n = onset.len();
    if n < 3 || fps.is_nan() || fps <= 0.0 {
        return beats.iter().map(|&b| (b, false)).collect();
    }
    let reach = (REFINE_REACH_S * fps).ceil() as usize;
    let around = fps.round() as usize;
    let found: Vec<Option<(f64, f32)>> = beats
        .iter()
        .map(|&b| {
            let c = (b - t0) * fps;
            if !(c >= 0.0 && c < n as f64) {
                return None;
            }
            let j0 = c.round() as usize;
            let (lo, hi) = (j0.saturating_sub(reach).max(1), (j0 + reach).min(n - 2));
            let mut best: Option<(f64, f64, usize)> = None;
            for j in lo..=hi {
                let (y0, y1, y2) = (onset[j - 1] as f64, onset[j] as f64, onset[j + 1] as f64);
                if !(y1 > y0 && y1 >= y2) {
                    continue;
                }
                let curve = y0 - 2.0 * y1 + y2;
                let pos = j as f64 + if curve < 0.0 { (0.5 * (y0 - y2) / curve).clamp(-0.5, 0.5) } else { 0.0 };
                let dt = (pos - c) / fps;
                let w = y1 * (-0.5 * (dt / REFINE_SPREAD_S).powi(2)).exp();
                if best.is_none_or(|b| w > b.1) {
                    best = Some((pos, w, j));
                }
            }
            let (pos, _, j) = best?;
            let mut local: Vec<f32> = onset[j.saturating_sub(around)..(j + around).min(n)].to_vec();
            local.sort_by(f32::total_cmp);
            let median = local[local.len() / 2];
            let mut dev: Vec<f32> = local.iter().map(|v| (v - median).abs()).collect();
            dev.sort_by(f32::total_cmp);
            let mad = dev[dev.len() / 2].max(1e-6);
            (onset[j] > median + REFINE_SURE_MADS * mad).then_some((t0 + pos / fps, onset[j]))
        })
        .collect();
    let mut hits: Vec<f32> = found.iter().flatten().map(|f| f.1).collect();
    hits.sort_by(f32::total_cmp);
    let usual = hits.get(hits.len() / 2).copied().unwrap_or(0.0);
    let found: Vec<Option<f64>> = found.into_iter().map(|f| f.filter(|f| f.1 >= PULSE_HIT * usual).map(|f| f.0)).collect();
    let mut shifts: Vec<f64> = beats.iter().zip(&found).filter_map(|(b, r)| r.map(|r| r - b)).collect();
    shifts.sort_by(f64::total_cmp);
    let shift = shifts.get(shifts.len() / 2).copied().unwrap_or(0.0);
    beats.iter().zip(found).map(|(&b, r)| r.map_or((b + shift, false), |r| (r, true))).collect()
}

/// A grid from one end may have its own meter. Bound values from
/// stored analysis before they determine the number of beats in a bar.
fn end_meter(row: &TrackAnalysis, local: i32) -> i32 {
    [local, row.beats_per_bar].into_iter().find(|m| (2..=4).contains(m)).unwrap_or(4)
}

/// Refined beats as stored: cleaned ([`curve::cleaned`]), every `meter`-th one starting a bar, counted along the beats
/// themselves from the phase their kick and chords give ([`structure::bar_phase`]), so a drifting tempo does not move
/// the bars.
fn end_beats(refined: &[(f64, bool)], f: &Features, meter: i64) -> Vec<Beat> {
    let heard: Vec<Beat> = refined.iter().map(|&(t, sure)| Beat { at_ms: (t * 1000.0).round() as i64, downbeat: false, sure }).collect();
    let mut beats = curve::cleaned(&heard);
    let times: Vec<f64> = beats.iter().map(|b| b.at_ms as f64 / 1000.0).collect();
    let phase = structure::bar_phase(f, &times, meter as usize);
    for (i, b) in beats.iter_mut().enumerate() {
        b.downbeat = i % meter as usize == phase;
    }
    beats
}

/// A bar and its pitch-class profile, while an end's changes are read.
type ProfiledBar = (BarProfile, [f32; 12], Vec<BeatSound>);

/// The mean pitch-class profile of `[from_s, to_s)`, its classes summing to 1.
fn chroma_of(f: &Features, from_s: f64, to_s: f64) -> [f32; 12] {
    let mut sum = [0f32; 12];
    if f.chroma_step > 0.0 {
        let at = |t: f64| (((t - f.chroma_t0) / f.chroma_step).round().max(0.0) as usize).min(f.chroma.len());
        for frame in &f.chroma[at(from_s)..at(to_s)] {
            for (s, v) in sum.iter_mut().zip(frame) {
                *s += v;
            }
        }
    }
    let total: f32 = sum.iter().sum();
    if total > 0.0 {
        sum.iter_mut().for_each(|v| *v /= total);
    }
    sum
}

/// One stretch of music's beat grid; all zeros when it could not be measured.
#[derive(Default, Clone, Copy, Debug)]
pub struct Grid {
    pub bpm: f64,
    pub confidence: f32,
    pub offset_ms: f64,
    pub stability: f32,
    pub downbeat_phase: i32,
    /// Where it holds, ms, when only over a run of the stretch ([`tempo::clean_run`]).
    pub span_ms: Option<(i64, i64)>,
}

/// The beat grid of `[from_s, to_s)` alone, its offset in track time. When one grid does not hold over all of it,
/// the grid of its longest steady run (the later one for an ending, `late`).
pub(crate) fn window_grid(f: &Features, from_s: f64, to_s: f64, meter: i64, late: bool) -> Grid {
    if f.fps.is_nan() || f.fps <= 0.0 || to_s - from_s < GRID_WINDOW_S / 2.0 {
        return Grid::default();
    }
    let a = (((from_s - f.t0) * f.fps).round().max(0.0) as usize).min(f.onset.len());
    let b = (((to_s - f.t0) * f.fps).round().max(0.0) as usize).min(f.onset.len());
    if b <= a {
        return Grid::default();
    }
    let t = tempo::estimate_with(&f.onset[a..b], f.fps, f.t0 + a as f64 / f.fps, f.lead.as_ref());
    if !(t.bpm > 0.0 && t.bpm.is_finite()) {
        return Grid::default();
    }
    let (t, span) = match steady_run(&t, late).filter(|(r, span)| tempo::on_beat(&f.onset, f.fps, f.t0, r.period_s, r.offset_s, *span) >= tempo::RUN_MIN_ON_BEAT) {
        Some((run, span)) => (run, Some(span)),
        None => (t, None),
    };
    let window = span.unwrap_or((from_s, to_s));
    let db = structure::downbeat(&t, f, window, Some(meter));
    let ms = |s: f64| (s * 1000.0).round() as i64;
    Grid { bpm: t.bpm, confidence: t.confidence, offset_ms: t.offset_s * 1000.0, stability: t.stability, downbeat_phase: db.phase, span_ms: span.map(|(a, b)| (ms(a), ms(b))) }
}

/// `t` over its longest steady run, and the run's first and last beat, seconds: when `t` does not hold as one grid
/// and the run does better.
fn steady_run(t: &tempo::Tempo, late: bool) -> Option<(tempo::Tempo, (f64, f64))> {
    if t.stability >= plan::MIN_STABILITY {
        return None;
    }
    let (a, b) = tempo::clean_run(&t.beats, t.period_s, late)?;
    let beats = &t.beats[a..b];
    let (first, period, rms) = tempo::fit_grid(beats, t.period_s);
    let stability = tempo::stability(beats, period, rms);
    (period > 0.0 && stability > t.stability).then(|| {
        let run = tempo::Tempo { bpm: 60.0 / period, offset_s: first.rem_euclid(period), stability, beats: beats.to_vec(), period_s: period, ..t.clone() };
        (run, (beats[0], beats[beats.len() - 1]))
    })
}

/// Wall-clock ms since the epoch.
fn now_ms() -> i64 {
    nori_time::unix_ms()
}

/// A `TrackAnalysis` plus the working data behind it, for tests and diagnostics.
pub struct Analysis {
    pub track: TrackAnalysis,
    pub tempo: tempo::Tempo,
}

/// The analysis of one track once the rhythm model has read its ends: measured again by what it heard, as the sound alone
/// can take a syncopated song at 3/4 of its beat or its bars a beat late.
pub fn finish_read(song_id: &str, mut f: Features, intro: &beats::EndRead, outro: &beats::EndRead) -> TrackAnalysis {
    f.lead = lead::Lead::of(intro, outro);
    let (Analysis { mut track, .. }, steady) = measure(song_id, &f);
    let [sound_in, sound_out] = [&track.intro_bars, &track.outro_bars].map(|bars| bars.iter().map(|bar| bar.change).collect());
    beats::merge(&mut track, beats::MixEnd::Intro, intro);
    beats::merge(&mut track, beats::MixEnd::Outro, outro);
    // Only now is it settled where bars and parts start.
    if let Some(Steady { song, bar_s }) = steady {
        contour::returns(&f, song, bar_s, [
            (&mut track.intro_bars, Some(contour::Heard::new(sound_in, intro, &track.intro_beats))),
            (&mut track.outro_bars, Some(contour::Heard::new(sound_out, outro, &track.outro_beats))),
        ]);
    }
    track
}

/// Runs the whole-track steps on the features of one track.
pub fn finish(song_id: &str, f: &Features) -> Analysis {
    let (mut done, steady) = measure(song_id, f);
    if let Some(Steady { song, bar_s }) = steady {
        contour::returns(f, song, bar_s, [(&mut done.track.intro_bars, None), (&mut done.track.outro_bars, None)]);
    }
    done
}

/// A song one grid holds through: its music and the length of a bar, seconds.
struct Steady {
    song: (f64, f64),
    bar_s: f64,
}

/// All but the returning phrases, which need the final bars and are looked for only in a steady song.
fn measure(song_id: &str, f: &Features) -> (Analysis, Option<Steady>) {
    let duration_ms = (f.duration_s * 1000.0).round() as i64;
    let (s0, s1) = loudness::silence_trim(&f.blocks_raw);
    let (s0, s1) = (s0.min(duration_ms), s1.min(duration_ms));
    let lufs = loudness::integrated(&f.blocks_k);
    let (mr0, mr1) = loudness::mixramp(&f.blocks_k, lufs).map_or((s0, s1), |(a, b)| (a.clamp(s0, s1.max(s0)), b.clamp(s0, s1.max(s0))));
    let silent = s1 <= s0;
    let music = if silent { (0.0, f.duration_s) } else { (s0 as f64 / 1000.0, s1 as f64 / 1000.0) };

    let lead = f.lead.as_ref();
    let led = lead.and_then(|l| l.grid(music));
    let t = if silent { tempo::Tempo::default() } else { led.unwrap_or_else(|| tempo::estimate_with(&f.onset, f.fps, f.t0, lead)) };
    let db = structure::downbeat(&t, f, music, lead.and_then(|l| l.meter));
    let meter = db.meter();
    let grid_ok = t.bpm > 0.0 && t.confidence >= CUE_MIN_CONFIDENCE && t.stability >= CUE_MIN_STABILITY;
    // A short hidden track after a long silence: the song proper ends at the silence, and its outro, end grid and
    // end voices are measured there.
    let gap = if silent { None } else { loudness::last_gap(&f.blocks_raw, LONG_GAP_MS) };
    let leave = gap.filter(|(_, g1)| s1 - g1 <= plan::MAX_SKIP_MS);
    let song = leave.map_or(music, |(g0, _)| (music.0, g0 as f64 / 1000.0));
    let (intro, outro) = if silent { (0.0, 0.0) } else { structure::cues(&t, &db, f, song, grid_ok) };
    let (key, key_confidence) = if silent { (0, 0.0) } else { structure::key_of(structure::tuned_profile(f)) };
    // Brightness of the outro and intro windows, for the pair gates in `plan`.
    let (outro_centroid, intro_centroid) =
        if silent { (0.0, 0.0) } else { (window_mean(&f.centroid, f.fps, f.t0, outro, song.1), window_mean(&f.centroid, f.fps, f.t0, music.0, intro)) };

    let bar_s = if t.bpm > 0.0 { 60.0 / t.bpm * meter as f64 } else { 0.0 };
    let found = if silent || !grid_ok { None } else { structure::drop_point(&t, &db, f, music) };
    let drop = found.map(|d| d.at);
    // The last drop, after the first one.
    let last_drop = if silent || !grid_ok { None } else { structure::last_drop(&t, &db, f, music, drop) };

    // Where to leave: a closing breakdown, or the gap before a hidden track.
    let exit = if silent { None } else { structure::breakdown(&t, &db, f, music, song.1, grid_ok) }.or(leave.map(|(g0, _)| g0 as f64 / 1000.0));
    let stop = if silent { None } else { loudness::cold_stop(&f.blocks_raw, (song.1 * 1000.0).round() as i64) };
    let vocal = if silent || f.instrumental { None } else { vocal_span(f, if bar_s >= 1.0 { bar_s } else { 2.0 }, song) };

    const HARMONY_S: f64 = crate::types::Edge::HARMONY_MS as f64 / 1000.0;
    let harmony = |e: crate::types::Edge, from: f64, to: f64| crate::types::Edge { harmony: structure::chroma_between(f, from, to).map(|v| v as f32).to_vec(), tuning: structure::sure_tuning(f) as f32, ..e };

    // How far each end holds its level, in bars from the first bar line (two-second blocks without a grid).
    let steady_intro = if silent {
        0
    } else {
        let ms = |t: f64| (t * 1000.0).round() as i64;
        let (first, bar) = structure::bar_grid(&t, &db, music).unwrap_or((music.0, 2.0));
        loudness::steady_intro(&f.blocks_raw, (s0, s1), ms(first), ms(bar))
    };

    // The end's grid is measured where a mix leaves: before a closing breakdown, whose beat has dropped away.
    let outro_to = exit.filter(|e| e - music.0 >= GRID_WINDOW_S).unwrap_or(song.1);
    let (outro_grid, intro_grid) = if silent {
        (Grid::default(), Grid::default())
    } else {
        (
            window_grid(f, (outro_to - GRID_WINDOW_S).max(music.0), outro_to, meter, true),
            window_grid(f, music.0, (music.0 + GRID_WINDOW_S).min(music.1), meter, false),
        )
    };

    // Each end in bars on its own grid (the whole song's when it has none); the ending's runs to the music's end, its
    // closing breakdown included.
    let (intro_bars, outro_bars, intro_beats, outro_beats) = if silent {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    } else {
        let bar_s = if bar_s >= 1.0 { bar_s } else { BLOCK_S };
        let n = ((music.1 - music.0) / bar_s).floor() as usize;
        // A sung bar's frames reach the floor real singing reaches, whatever the song's median.
        let sung = sung_level(&(0..n).map(|i| voice_level(f, music.0 + i as f64 * bar_s, music.0 + (i + 1) as f64 * bar_s)).collect::<Vec<_>>()).map(|l| l.max(SUNG_FLOOR));
        let strong = {
            let (a, b) = (((music.0 - f.t0) * f.fps).max(0.0) as usize, ((music.1 - f.t0) * f.fps).max(0.0) as usize);
            let mut on = f.onset[a.min(f.onset.len())..b.min(f.onset.len())].to_vec();
            on.sort_by(f32::total_cmp);
            on.get(on.len() * 9 / 10).copied().unwrap_or(0.0)
        };
        let whole = Grid { bpm: t.bpm, offset_ms: t.offset_s * 1000.0, downbeat_phase: db.phase, ..Grid::default() };
        let pick = |g: &Grid| if g.bpm > 0.0 && g.bpm.is_finite() { *g } else { whole };
        // Where the rhythm model hears bars start, once it has read the ends.
        let bars_on = |end: usize, own: &Grid| match lead.and_then(|l| l.bars(end)) {
            Some(g) => (Grid { bpm: g.bpm, offset_ms: g.offset_ms, downbeat_phase: g.downbeat_phase, ..Grid::default() }, i64::from(g.beats_per_bar)),
            None => (pick(own), meter),
        };
        let ((gi, mi), (go, mo)) = (bars_on(0, &intro_grid), bars_on(1, &outro_grid));
        let beats_of = |from: f64, to: f64| {
            let these: Vec<f64> = t.beats.iter().copied().filter(|b| (from..to).contains(b)).collect();
            end_beats(&refine(&these, &f.onset, f.fps, f.t0), f, meter)
        };
        // A pad can keep swelling in time long after the drums leave.
        // Keep the closing bars for the fade, but only offer that passage
        // for beat matching if the measured attacks return.
        let mut ending = beats_of(song.1 - END_BEATS_S, song.1);
        if let Some(at) = exit {
            let last = ((at + REFINE_REACH_S) * 1000.0).round() as i64;
            let cut = ending.partition_point(|beat| beat.at_ms <= last);
            if !ending[cut..].iter().any(|beat| beat.sure) {
                ending.truncate(cut);
            }
        }
        (
            end_bars(f, &gi, mi, music, true, sung, strong),
            end_bars(f, &go, mo, song, false, sung, strong),
            beats_of(music.0, music.0 + END_BEATS_S),
            ending,
        )
    };

    let track = TrackAnalysis {
        song_id: song_id.to_string(),
        analysis_version: ANALYSIS_VERSION,
        duration_ms,
        bpm: if t.bpm.is_finite() { t.bpm } else { 0.0 },
        bpm_confidence: t.confidence,
        beat_offset_ms: t.offset_s * 1000.0,
        stability: t.stability,
        downbeat_phase: db.phase,
        downbeat_confidence: db.confidence,
        beats_per_bar: if silent || t.bpm <= 0.0 { 0 } else { meter as i32 },
        lufs: lufs as f32,
        key,
        key_confidence,
        silence_start_ms: s0,
        silence_end_ms: s1,
        mixramp_start_ms: mr0,
        mixramp_end_ms: mr1,
        intro_end_ms: (intro * 1000.0).round() as i64,
        outro_start_ms: (outro * 1000.0).round() as i64,
        outro_centroid,
        intro_centroid,
        intro_bars,
        outro_bars,
        intro_beats,
        outro_beats,
        analysed_ms: now_ms(),
        outro_bpm: outro_grid.bpm,
        outro_bpm_confidence: outro_grid.confidence,
        outro_beat_offset_ms: outro_grid.offset_ms,
        outro_stability: outro_grid.stability,
        outro_downbeat_phase: outro_grid.downbeat_phase,
        intro_bpm: intro_grid.bpm,
        intro_bpm_confidence: intro_grid.confidence,
        intro_beat_offset_ms: intro_grid.offset_ms,
        intro_stability: intro_grid.stability,
        intro_downbeat_phase: intro_grid.downbeat_phase,
        drop_ms: drop.map_or(0, |d| (d * 1000.0).round() as i64),
        drop_runup_tonal_db: found.map_or(0.0, |d| d.runup_tonal_db),
        exit_ms: exit.map_or(0, |e| (e * 1000.0).round() as i64),
        gap_ms: gap.map_or(0, |g| g.0),
        gap_end_ms: gap.map_or(0, |g| g.1),
        stop_ms: stop.unwrap_or(0),
        intro_beats_per_bar: 0,
        outro_beats_per_bar: 0,
        intro_grid_source: beats::GRID_CLASSICAL,
        outro_grid_source: beats::GRID_CLASSICAL,
        last_drop_ms: last_drop.map_or(0, |d| (d * 1000.0).round() as i64),
        vocal_start_ms: vocal.map_or(0, |v| (v.0 * 1000.0).round() as i64),
        vocal_end_ms: vocal.map_or(0, |v| (v.1 * 1000.0).round() as i64),
        vocals: Vec::new(),
        steady_intro_ms: steady_intro,
        overview: f.overview.clone(),
        head: f.head.clone().map(|e| harmony(e, music.0, (music.0 + HARMONY_S).min(song.1))),
        tail: f.tail.clone().map(|e| harmony(e, (song.1 - HARMONY_S).max(music.0), song.1)),
        intro_grid_from_ms: intro_grid.span_ms.map_or(0, |s| s.0),
        intro_grid_to_ms: intro_grid.span_ms.map_or(0, |s| s.1),
        outro_grid_from_ms: outro_grid.span_ms.map_or(0, |s| s.0),
        outro_grid_to_ms: outro_grid.span_ms.map_or(0, |s| s.1),
    };
    (Analysis { track, tempo: t }, grid_ok.then_some(Steady { song, bar_s }))
}

/// Analyses one whole track of mono samples at `sample_rate`.
#[cfg(any(test, feature = "synth"))]
pub fn analyse(song_id: &str, pcm: &[f32], sample_rate: u32) -> Analysis {
    let mut a = Analyzer::new(sample_rate, (pcm.len() as u64 * 1000) / sample_rate.max(1) as u64);
    a.feed(pcm);
    let f = a.take_features();
    finish(song_id, &f)
}

/// Analyses interleaved little-endian PCM bytes, 16-bit or float.
#[cfg(any(test, feature = "synth"))]
pub fn analyse_bytes(song_id: &str, pcm: &[u8], sample_rate: i32, channels: i32, encoding: crate::pcm::Encoding) -> Analysis {
    let ch = channels.clamp(1, 8) as usize;
    let rate = sample_rate.max(1) as u32;
    let width = encoding.width();
    let frames = pcm.len() / width / ch;
    let mut a = Analyzer::new(rate, frames as u64 * 1000 / rate as u64);
    // Converted in slices so the whole track never exists as f32 too.
    let chunk = 1024 * ch * width;
    for part in pcm.chunks(chunk) {
        let part = &part[..part.len() / (ch * width) * (ch * width)];
        if encoding == crate::pcm::Encoding::Float {
            let mut s = [0f32; 1024 * 8];
            for (d, b) in s.iter_mut().zip(part.as_chunks::<4>().0) {
                *d = f32::from_le_bytes(*b);
            }
            a.feed_interleaved(&s[..part.len() / 4], ch, |v| v);
        } else {
            let mut s = [0i16; 1024 * 8];
            for (d, b) in s.iter_mut().zip(part.as_chunks::<2>().0) {
                *d = i16::from_le_bytes(*b);
            }
            a.feed_interleaved(&s[..part.len() / 2], ch, |v| v as f32 / 32768.0);
        }
    }
    finish(song_id, &a.take_features())
}

