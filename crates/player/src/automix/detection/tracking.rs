//! Read beat times and bar positions together at each end of a recording.
//! A bar line is a property of a selected beat. Do not shift every bar
//! after a weak attack, or extrapolate a pulse through a rest.

use super::{Estimates, BEAT, DOWNBEAT};
use crate::automix::{refine, Beat, Features};

// A state is a beat within a four-, three- or two-beat bar. Each entry
// points to the state one beat earlier, within the same meter.
const PREVIOUS: [usize; 9] = [3, 0, 1, 2, 6, 4, 5, 8, 7];
// Changing tempo or meter abruptly should cost more than skipping a
// weak accent. A fresh start never fills in beats across the break.
const RESTART: f64 = 3.8;
// What each beat costs in a run at about half or double the usual tempo.
// Without it a few soft or busy bars change how the song is counted.
const OTHER_TEMPO: f64 = 0.6;

fn first_in_bar(state: usize) -> bool {
    matches!(state, 0 | 4 | 7)
}

#[derive(Clone, Copy)]
struct Peak {
    support: f64,
    time: f64,
    beat: f32,
    bar: f32,
}

fn peaks<const N: usize>(rows: &[[f32; N]], start: f64, fps: f64, [beat, downbeat]: [usize; 2]) -> Vec<Peak> {
    let mut peaks = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let p = row[beat];
        if p < 0.04
            || rows[i.saturating_sub(3)..i].iter().any(|r| r[beat] >= p)
            || rows[i + 1..(i + 4).min(rows.len())]
                .iter()
                .any(|r| r[beat] > p)
        {
            continue;
        }
        let bar = rows[i.saturating_sub(2)..(i + 3).min(rows.len())]
            .iter()
            .map(|r| r[downbeat])
            .fold(0., f32::max);
        let shift = if i > 0 && i + 1 < rows.len() {
            let a = rows[i - 1][beat];
            let b = rows[i + 1][beat];
            (0.5 * (b - a) / (2. * p - a - b).max(1e-5)).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        peaks.push(Peak {
            support: 0.,
            time: start + (i as f64 + shift as f64) / fps,
            beat: p,
            bar,
        });
    }
    peaks
}

#[derive(Clone, Copy, Default)]
struct Step {
    score: f64,
    period: f64,
    previous: Option<(usize, usize)>,
}

fn evidence(p: f32) -> f64 {
    let p = f64::from(p);
    (p / (1. - p)).ln().clamp(-5., 5.)
}

/// Beat times and which of them start a bar. Count once to learn the usual
/// tempo, then again so that the whole passage keeps to it where it can.
fn path(peaks: &[Peak]) -> Option<(Vec<f64>, Vec<bool>)> {
    let first = count(peaks, None)?;
    let steady = usual_beat(peaks, &first).and_then(|usual| count(peaks, Some(usual)));
    Some(
        steady
            .unwrap_or(first)
            .into_iter()
            .map(|(i, bar)| (peaks[i].time, bar))
            .unzip(),
    )
}

/// The beat length, in seconds, that fills the most time. Clear beats weigh more.
fn usual_beat(peaks: &[Peak], beats: &[(usize, bool)]) -> Option<f64> {
    let gaps: Vec<(f64, f64)> = beats
        .windows(2)
        .map(|w| (&peaks[w[0].0], &peaks[w[1].0]))
        .map(|(a, b)| (b.time - a.time, f64::from(b.beat)))
        .filter(|(gap, _)| *gap < crate::automix::LONGEST_BEAT_MS as f64 / 1_000.)
        .collect();
    let near = |usual: f64| {
        gaps.iter()
            .filter(move |(gap, _)| (gap / usual).log2().abs() < 0.12)
            .fold((0., 0.), |(time, count), (gap, clear)| (time + gap * clear, count + clear))
    };
    let (time, count) = gaps
        .iter()
        .map(|&(gap, _)| near(gap))
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(time / count)
}

fn count(peaks: &[Peak], usual: Option<f64>) -> Option<Vec<(usize, bool)>> {
    let strong = peaks.iter().filter(|p| p.beat >= 0.5).count();
    if strong < 8 {
        return None;
    }
    // Keep the best explanation ending at each peak and bar position.
    // Look back at most one slow beat, plus the best restart so far.
    let mut paths: Vec<[Step; PREVIOUS.len()]> = Vec::with_capacity(peaks.len());
    let mut best = Step::default();
    let mut restart = Step::default();
    let mut next = 0;
    for (i, p) in peaks.iter().enumerate() {
        // Any elapsed rest may end the previous run. A restart is also
        // possible on a meter change, but costs several ordinary attacks.
        while next < i && p.time - peaks[next].time >= crate::automix::SHORTEST_BEAT_MS as f64 / 1_000. {
            for (position, step) in paths[next].iter().enumerate() {
                if step.score - RESTART > restart.score {
                    restart = Step {
                        score: step.score - RESTART,
                        period: 0.,
                        previous: Some((next, position)),
                    };
                }
            }
            next += 1;
        }
        let mut row = [restart; PREVIOUS.len()];
        for j in (0..next).rev() {
            let gap = p.time - peaks[j].time;
            if gap > crate::automix::LONGEST_BEAT_MS as f64 / 1_000. {
                break;
            }
            let other = usual.is_some_and(|usual| (gap / usual).log2().abs() > 0.55);
            for (slot, &prev) in row.iter_mut().zip(&PREVIOUS) {
                let prior = paths[j][prev];
                let drift = if prior.period > 0. {
                    gap / prior.period - 1.
                } else {
                    0.
                };
                let score = prior.score - 40. * drift.powi(2) - if other { OTHER_TEMPO } else { 0. };
                if score > slot.score {
                    let period = if prior.period == 0. {
                        gap
                    } else {
                        0.5 * (prior.period + gap)
                    };
                    *slot = Step {
                        score,
                        period,
                        previous: Some((j, prev)),
                    };
                }
            }
        }
        // Require stronger evidence for shorter meters. Otherwise a
        // four-beat groove can acquire an extra bar on its backbeat.
        let attack = p.support + evidence(p.beat) - evidence(0.45);
        let accent = 0.4 * (evidence(p.bar) - evidence(0.45)).clamp(-3., 3.);
        for (k, step) in row.iter_mut().enumerate() {
            let penalty = match k {
                7.. => 0.20,
                4.. => 0.06,
                _ => 0.0,
            };
            step.score += attack + if first_in_bar(k) { accent } else { 0.0 } - penalty;
            if step.score > best.score {
                best = Step {
                    score: step.score,
                    period: 0.,
                    previous: Some((i, k)),
                };
            }
        }
        paths.push(row);
    }
    let mut beats = Vec::new();
    let mut end = best.previous;
    while let Some((i, k)) = end {
        beats.push((i, first_in_bar(k) && peaks[i].bar > 0.055));
        end = paths[i][k].previous;
    }
    if beats.len() < 8 || beats.len() * 3 < strong * 2 || beats.len() * 2 > strong * 3 {
        return None;
    }
    beats.reverse();
    Some(beats)
}

fn reinforce(peaks: &mut [Peak], rhythm: &[f64]) {
    if rhythm.len() < 12 {
        return;
    }
    // Count support in both directions. A double-time or half-time
    // estimate should not prevail merely because the grids coincide
    // on every other beat.
    let strong = peaks.iter().filter(|p| p.beat >= 0.5).count();
    let near = |t: f64| {
        let i = rhythm.partition_point(|&b| b < t);
        rhythm[i.saturating_sub(1)..(i + 1).min(rhythm.len())]
            .iter()
            .any(|b| (b - t).abs() <= 0.065)
    };
    let hits = peaks
        .iter()
        .filter(|p| p.beat >= 0.5 && near(p.time))
        .count();
    if (hits as f64) < 0.65 * strong.max(rhythm.len()) as f64 {
        return;
    }
    for p in peaks {
        p.support = if near(p.time) { 0.85 } else { -0.25 };
    }
}

impl Estimates {
    pub(in crate::automix) fn end_beats(
        &self,
        f: &Features,
        from: f64,
        to: f64,
        rhythm: &[f64],
    ) -> Option<Vec<Beat>> {
        let begin = self.index(from);
        let rows = self.scores.get(begin..self.index(to))?;
        if rows.is_empty() {
            return None;
        }
        let mut candidates = peaks(rows, self.t0 + begin as f64 / self.fps, self.fps, [BEAT, DOWNBEAT]);
        reinforce(&mut candidates, rhythm);
        let (times, bars) = path(&candidates)?;
        let points = refine(&times, &f.onset, f.fps, f.t0);
        Some(
            points
                .into_iter()
                .zip(bars)
                .map(|((t, sure), downbeat)| Beat {
                    at_ms: (t.max(0.) * 1000.).round() as i64,
                    downbeat,
                    sure,
                })
                .collect(),
        )
    }
}

// Two readers can agree on the start of an irregular bar. Let the
// regular path double or halve the odds of an accent without overruling
// strong evidence. Keep every selected beat at its measured time.
#[cfg(any(test, feature = "neural-beats"))]
pub(in crate::automix) fn second_pass(rows: &[[f32; 2]], fps: f64) -> Option<(Vec<f64>, Vec<f64>)> {
    let candidates = peaks(rows, 0., fps, [0, 1]);
    let (times, bars) = path(&candidates)?;
    let mut peaks = candidates.iter();
    let scores: Vec<_> = times
        .iter()
        .zip(bars)
        .map(|(&time, first)| {
            let peak = peaks.find(|p| p.time == time).expect("a path selects existing peaks in order");
            let p = f64::from(peak.bar);
            if first { 2. * p / (1. + p) } else { p / (2. - p) }
        })
        .collect();
    let mut starts = Vec::new();
    for (i, &v) in scores.iter().enumerate() {
        let left = i == 0 || times[i] - times[i - 1] >= crate::automix::LONGEST_BEAT_MS as f64 / 1_000. || v > scores[i - 1];
        let right = i + 1 == scores.len() || times[i + 1] - times[i] >= crate::automix::LONGEST_BEAT_MS as f64 / 1_000. || v >= scores[i + 1];
        if v > 0.5 && left && right {
            starts.push(times[i]);
        }
    }
    Some((times, starts))
}

#[cfg(test)]
mod tests {
    use super::super::network;
    use super::*;
    fn passage(start: f64, space: f64, meter: usize, n: usize) -> Vec<Peak> {
        (0..n)
            .map(|k| Peak {
                support: 0.,
                time: start + space * k as f64,
                beat: 0.94,
                bar: if k % meter == 0 { 0.87 } else { 0.01 },
            })
            .collect()
    }
    #[test]
    fn only_a_matching_pulse_can_reinforce_attacks() {
        let mut peaks = passage(0.0, 0.5, 4, 36);
        for step in [0.25, 1.0] {
            let other: Vec<_> = (0..(18.0 / step) as usize)
                .map(|k| k as f64 * step)
                .collect();
            reinforce(&mut peaks, &other);
            assert!(peaks.iter().all(|p| p.support == 0.0));
        }
        let same: Vec<_> = peaks[1..].iter().map(|p| p.time).collect();
        reinforce(&mut peaks, &same);
        assert!(peaks[0].support < 0.0 && peaks[1..].iter().all(|p| p.support > 0.0));
    }
    #[test]
    fn each_strong_downbeat_counts_in_duple_meter() {
        let peaks = passage(0.0, 0.5, 2, 36);
        assert_eq!(
            path(&peaks).unwrap().1,
            (0..36).map(|i| i % 2 == 0).collect::<Vec<_>>()
        );
    }
    #[test]
    fn one_weak_attack_and_an_extra_offbeat_do_not_shift_the_bars() {
        let mut peaks = passage(0.0, 0.5, 4, 36);
        peaks[13].beat = 0.13;
        peaks.insert(
            20,
            Peak {
                support: 0.,
                time: 9.75,
                beat: 0.74,
                bar: 0.64,
            },
        );
        let (times, bars) = path(&peaks).unwrap();
        assert_eq!(times, (0..36).map(|i| i as f64 * 0.5).collect::<Vec<_>>());
        assert_eq!(bars, (0..36).map(|i| i % 4 == 0).collect::<Vec<_>>());
    }
    #[test]
    fn a_break_can_change_both_tempo_and_meter_without_inventing_beats() {
        let mut peaks = passage(7.0, 0.5, 4, 23);
        peaks.extend(passage(25.0, 0.37, 3, 36));
        let (times, bars) = path(&peaks).unwrap();
        assert_eq!(times, peaks.iter().map(|p| p.time).collect::<Vec<_>>());
        assert_eq!(bars, peaks.iter().map(|p| p.bar > 0.5).collect::<Vec<_>>());
    }
    /// Songs with a half-time feel often have weak attacks between strong
    /// ones for a few bars. The count should not halve and come back.
    #[test]
    fn a_few_softer_bars_keep_the_tempo_of_the_song() {
        let mut peaks = passage(0.0, 0.4, 4, 60);
        for k in (25..34).step_by(2) {
            peaks[k].beat = 0.2;
        }
        let (times, bars) = path(&peaks).unwrap();
        assert_eq!(times, (0..60).map(|i| i as f64 * 0.4).collect::<Vec<_>>());
        assert_eq!(bars, (0..60).map(|i| i % 4 == 0).collect::<Vec<_>>());
    }
    #[test]
    fn local_maxima_include_both_edges_but_only_one_per_plateau() {
        let mut rows = [[0.0; network::OUTPUTS]; 25];
        for i in [0, 5, 6, 7, 24] {
            rows[i][BEAT] = 0.95;
        }
        rows[7][DOWNBEAT] = 0.94;
        let found = peaks(&rows, 3., 40., [BEAT, DOWNBEAT]);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].time, 3.);
        assert_eq!(found[2].time, 3.6);
        assert_eq!(found[1].bar, 0.94);
        assert!(path(&found).is_none());
    }
    #[test]
    fn a_strong_pickup_can_move_one_bar_line_without_moving_the_beat() {
        let mut rows = [[0.; 2]; 750];
        for i in 0..30 {
            rows[i * 25] = [0.94, if i % 4 == 0 { 0.87 } else { 0.01 }];
        }
        rows[12 * 25][1] = 0.40;
        rows[13 * 25][1] = 0.90;
        let (times, bars) = second_pass(&rows, 50.).unwrap();
        assert_eq!(times, (0..30).map(|i| i as f64 / 2.).collect::<Vec<_>>());
        assert_eq!(bars, [0., 2., 4., 6.5, 8., 10., 12., 14.]);
    }

    #[test]
    fn a_scattering_of_weak_attacks_leaves_the_measured_beats_alone() {
        let mut peaks = passage(0., 0.38, 4, 55);
        for p in &mut peaks {
            p.beat = 0.15;
        }
        assert!(path(&peaks).is_none());
    }
}
