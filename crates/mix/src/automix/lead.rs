//! What the rhythm model hears at a song's two ends tells of all of it: its tempo, and where bars start. The sound
//! alone can take a syncopated song at 3/4 or half of its beat.

use super::beats::{confident, EndGrid, EndRead};
use super::plan::MIN_BPM_CONFIDENCE;
use super::tempo::{self, Tempo};

/// The beats of both ends, at one tempo.
pub(super) struct Lead {
    /// Each end's: seconds, and whether a bar starts there.
    beats: [Vec<(f64, bool)>; 2],
    period: f64,
    /// Beats in a bar, when the ends agree.
    pub(super) meter: Option<i64>,
    grids: [Option<EndGrid>; 2],
}

/// How far apart two tempos may be and still be one song's.
const ONE_TEMPO: f64 = 0.04;
/// How far a beat may be from the time asked for, seconds.
const REACH_S: f64 = 0.07;
/// How far a beat may be off one grid through the whole song, seconds, and how many of an end's must be on it.
const ON_GRID_S: f64 = 0.035;
const ON_GRID: f64 = 0.85;
/// The fewest beats that tell of an end.
const MIN_BEATS: usize = 16;
/// The most counts of the beats between the ends that are tried on either side of the likeliest.
const COUNTS: i64 = 6;
/// How much a bar line the model hears counts for beside the kick and the chords, which are in standard deviations.
const BAR: f64 = 4.0;

impl Lead {
    pub(super) fn of(intro: &EndRead, outro: &EndRead) -> Option<Lead> {
        let sure = |r: &EndRead| r.grid.filter(|g| g.confidence >= MIN_BPM_CONFIDENCE && g.bpm > 0.0 && g.bpm.is_finite() && r.beats.len() >= MIN_BEATS);
        let grids = [sure(intro), sure(outro)];
        let bpm = match grids.map(|g| g.map(|g| g.bpm)) {
            // Counted in halves at one end: the usual one of the two.
            [Some(a), Some(b)] if (tempo::fold(a, b) / a - 1.0).abs() <= ONE_TEMPO => [a, b].into_iter().min_by(|a, b| tempo::unusual(*a).total_cmp(&tempo::unusual(*b)))?,
            [Some(_), Some(_)] => return None,
            [a, b] => a.or(b)?,
        };
        let period = 60.0 / bpm;
        let mut meter = None;
        let mut beats = [Vec::new(), Vec::new()];
        let mut last = f64::MIN;
        for ((read, grid), out) in [intro, outro].into_iter().zip(grids).zip(&mut beats) {
            let Some(grid) = grid else { continue };
            // The two overlap in a short song.
            let own = read.beats.iter().map(|b| (b.at_ms as f64 / 1000.0, b.downbeat)).filter(|b| b.0 > last + 0.5 * period);
            if grid.bpm > 1.5 * bpm {
                // Of a count twice as fast, the beats its bars start on.
                let all: Vec<_> = own.collect();
                let odd = all.iter().enumerate().filter(|(i, b)| b.1 && i % 2 == 1).count();
                let even = all.iter().enumerate().filter(|(i, b)| b.1 && i % 2 == 0).count();
                out.extend(all.into_iter().skip(usize::from(odd > even)).step_by(2).map(|b| (b.0, false)));
            } else {
                out.extend(own);
                if grid.bpm > 0.75 * bpm {
                    let own = i64::from(grid.beats_per_bar);
                    meter = if meter.is_none_or(|m| m == own) { Some(own) } else { Some(0) };
                }
            }
            last = out.last().map_or(last, |b| b.0);
        }
        Some(Lead { beats, period, meter: meter.filter(|m| *m > 0), grids })
    }

    /// The grid of the intro (0) or the outro (1) when it holds all through and its bars are sure.
    pub(super) fn bars(&self, end: usize) -> Option<EndGrid> {
        self.grids[end].filter(|g| confident(g) && g.other_phase.is_none() && g.span_ms.is_none())
    }

    /// How much a beat of `period` seconds counts for beside others.
    pub(super) fn weight(&self, period: f64) -> f64 {
        let distance = (period / self.period - 1.0).abs();
        1.0 + (1.0 - (distance - 0.04).max(0.0) / 0.10).max(0.0)
    }

    /// How surely a bar starts at `t`.
    pub(super) fn bar_accent(&self, t: f64) -> f64 {
        let near = |beats: &Vec<(f64, bool)>| {
            let i = beats.partition_point(|b| b.0 < t);
            beats[i.saturating_sub(1)..(i + 1).min(beats.len())].iter().filter(|b| (b.0 - t).abs() <= REACH_S).min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs())).is_some_and(|b| b.1)
        };
        if self.beats.iter().any(near) { BAR } else { 0.0 }
    }

    /// One straight grid through both ends, where the song keeps time.
    pub(super) fn grid(&self, music: (f64, f64)) -> Option<Tempo> {
        let ends: Vec<Vec<f64>> = self.beats.iter().filter(|b| b.len() >= MIN_BEATS).map(|b| b.iter().map(|b| b.0).collect()).collect();
        let fits: Vec<(f64, f64)> = ends.iter().map(|b| { let (at, period, _) = tempo::fit_grid(b, self.period); let mid = (b[0] + b[b.len() - 1]) / 2.0; (at + ((mid - at) / period).round() * period, period) }).collect();
        let share = |b: &Vec<f64>, at: f64, period: f64| b.iter().filter(|t| ((*t - at) / period - ((*t - at) / period).round()).abs() * period <= ON_GRID_S).count() as f64 / b.len() as f64;
        let worst = |at: f64, period: f64| ends.iter().map(|b| share(b, at, period)).fold(1.0, f64::min);
        let (hits, at, period) = match fits[..] {
            [(at, period)] => (worst(at, period), at, period),
            // Which count of beats lies between the two is told by the beats on either side of it.
            [(a, p), (b, q)] => {
                let likely = (2.0 * (b - a) / (p + q)).round() as i64;
                (likely - COUNTS..=likely + COUNTS).filter(|n| *n > 0).map(|n| { let period = (b - a) / n as f64; (worst(a, period), a, period) }).max_by(|x, y| x.0.total_cmp(&y.0))?
            }
            _ => return None,
        };
        if hits < ON_GRID || (period / self.period - 1.0).abs() > ONE_TEMPO {
            return None;
        }
        let offset = at.rem_euclid(period);
        let (from, to) = (ends[0][0] - 0.5 * period, ends[ends.len() - 1].last()? + 0.5 * period);
        let (first, last) = (((music.0.max(from) - offset) / period).ceil() as i64, ((music.1.min(to) - offset) / period).floor() as i64);
        let beats = (first..=last).map(|k| offset + k as f64 * period).collect();
        Some(Tempo { bpm: 60.0 / period, raw_bpm: 60.0 / period, confidence: 1.0, offset_s: offset, stability: hits as f32, beats, period_s: period })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Beat;

    /// `n` beats at `bpm` from `from` seconds, a bar every four from the first.
    fn read(from: f64, bpm: f64, n: usize) -> EndRead {
        let beats = (0..n).map(|i| Beat { at_ms: ((from + i as f64 * 60.0 / bpm) * 1000.0).round() as i64, downbeat: i % 4 == 0, sure: true }).collect();
        let beat_ms = 60_000.0 / bpm;
        let before = (from * 1000.0 / beat_ms + 1e-6).floor();
        let grid = EndGrid { bpm, offset_ms: from * 1000.0 - before * beat_ms, downbeat_phase: before as i32 % 4, confidence: 1.0, stability: 1.0, beats_per_bar: 4, ..EndGrid::default() };
        EndRead { grid: Some(grid), beats, ..EndRead::default() }
    }

    #[test]
    fn one_grid_runs_through_both_ends_of_a_song_that_keeps_time() {
        let beat = 60.0 / 125.0;
        // The outro's own tempo is a little off, as a short stretch's is: which beat it starts on still tells.
        let lead = Lead::of(&read(1.0, 125.0, 110), &read(1.0 + 360.0 * beat, 125.04, 110)).unwrap();
        let t = lead.grid((0.0, 240.0)).expect("it keeps time");
        assert!((t.bpm - 125.0).abs() < 0.03 && t.stability >= 0.85, "{} bpm, {}", t.bpm, t.stability);
        assert!(t.beats.windows(2).all(|w| (w[1] - w[0] - t.period_s).abs() < 1e-9) && t.beats.len() > 460, "the middle too: {}", t.beats.len());
        assert!((t.beats[0] - 1.0).abs() < 0.02);
        assert_eq!(lead.meter, Some(4));
        assert!(lead.bar_accent(1.0 + 4.0 * beat + 0.03) > 0.0 && lead.bar_accent(1.0 + 5.0 * beat) == 0.0 && lead.bar_accent(90.0) == 0.0);
        // Half a beat was cut out of the middle, or a band slows down: no one grid.
        assert!(Lead::of(&read(1.0, 125.0, 110), &read(1.0 + 360.5 * beat, 125.0, 110)).unwrap().grid((0.0, 240.0)).is_none_or(|t| (t.bpm - 125.0).abs() < 0.3));
        let slows = Lead::of(&read(1.0, 125.0, 110), &read(180.0, 122.0, 110)).unwrap();
        assert!(slows.grid((0.0, 240.0)).is_none());
        assert!(slows.weight(beat) > slows.weight(beat * 4.0 / 3.0), "its tempo is known all the same");
    }

    #[test]
    fn an_end_counted_in_halves_is_told_from_the_other() {
        // 74 at one end and 148 at the other is a song at 148, 87 and 174 one at 87.
        let of = |a: f64, b: f64| Lead::of(&read(1.0, a, 80), &read(1.0 + 240.0 * 60.0 / a.max(b), b, 80)).unwrap();
        for (a, b, bpm) in [(74.0, 148.0, 148.0), (148.0, 74.0, 148.0), (87.0, 174.0, 87.0), (174.0, 87.0, 87.0)] {
            let t = of(a, b).grid((0.0, 300.0)).expect("one song");
            assert!((t.bpm - bpm).abs() < 0.05, "{a} and {b}: {}", t.bpm);
        }
        assert!(Lead::of(&read(1.0, 142.0, 80), &read(200.0, 105.0, 80)).is_none(), "two songs in one");
    }

    #[test]
    fn one_end_is_enough_and_none_is_not() {
        let lead = Lead::of(&EndRead::default(), &read(150.0, 100.0, 60)).unwrap();
        assert!((lead.grid((0.0, 190.0)).unwrap().bpm - 100.0).abs() < 0.01);
        assert!(Lead::of(&EndRead::default(), &read(150.0, 100.0, 8)).is_none());
        assert!(Lead::of(&EndRead::default(), &EndRead::default()).is_none());
    }

    /// The bars of a song lie where the model hears them, whatever the kick and the chords say.
    #[test]
    fn a_song_is_measured_again_by_what_the_model_heard() {
        let s = crate::automix::synth::Synth { secs: 120.0, ..crate::automix::synth::Synth::new(128.0) };
        let x = s.render();
        let mut a = crate::automix::analysis::Analyzer::new(s.rate, 120_000);
        a.feed(&x);
        let f = a.take_features();
        let own = crate::automix::finish("s", &f).track;
        // Bars a beat after those the sound tells.
        let beat = 60.0 / 128.0;
        let bar = (own.beat_offset_ms + f64::from(own.downbeat_phase + 1) * beat * 1000.0) / 1000.0;
        let end = bar + ((60.0 - bar) / (4.0 * beat)).ceil() * 4.0 * beat;
        let track = crate::automix::finish_read("s", f, &read(bar, 128.0, 100), &read(end, 128.0, 120));
        assert!((track.bpm - 128.0).abs() < 0.02);
        for bars in [&track.intro_bars, &track.outro_bars] {
            assert!(bars.len() > 8 && bars.iter().all(|b| { let n = (b.start_ms as f64 / 1000.0 - bar) / (4.0 * beat); (n - n.round()).abs() < 0.02 }), "{:?}", bars[0]);
        }
        assert_eq!((track.downbeat_phase - own.downbeat_phase).rem_euclid(4), 1);
    }
}
