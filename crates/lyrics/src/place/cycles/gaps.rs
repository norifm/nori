//! Identical short lines separated by rests. An attack can be missed,
//! leaving the last line squeezed onto the end of the preceding one.
//! Use intervals heard elsewhere to distinguish rests from missing calls.

use super::{acoustic, Repetitions, Run};

impl Repetitions<'_> {
    pub(super) fn calls(&self, first: usize) -> Option<Run> {
        let words = &self.chain.words;
        let edge = |i: usize| i == words.len() || self.chain.lines[words[i].at];
        if !edge(first) {
            return None;
        }
        let width = (1..=4.min(words.len() - first)).find(|w| edge(first + w))?;
        let same = |i: usize| {
            self.same(&words[first + i % width], &words[i + first])
                && edge(i + first) == i.is_multiple_of(width)
        };
        let mut n = 0;
        while n + first < words.len() && n < 9 * width && same(n) {
            n += 1;
        }
        if n < width * 4 || n >= width * 9 || !n.is_multiple_of(width) || !edge(n + first) {
            return None;
        }
        if first >= width
            && edge(first - width)
            && (0..width).all(|j| self.same(&words[first - width + j], &words[first + j]))
        {
            return None;
        }
        let old = &self.original[first..first + n];
        let mut gaps = old
            .iter()
            .step_by(width)
            .zip(old[width..].iter().step_by(width))
            .map(|(a, b)| b.from - a.from);
        let small = gaps.clone().min()?;
        if !gaps.any(|d| d >= 160 && d > 2 * small) {
            return None;
        }
        Some(Run {
            words: first..first + n,
            width,
            form: super::Form::Spaced,
        })
    }

    // A long gap alone is not evidence that anything is missing.
    // Two calls here must match three intervals outside the passage.
    fn interval(&self, run: &Run, times: &[u32]) -> Option<(usize, u32)> {
        let w = run.width;
        let words = &self.chain.words;
        let first = run.words.start;
        let end = run.words.end;
        let same = |i: usize| {
            i + 2 * w <= words.len()
                && (i + 2 * w == words.len() || self.chain.lines[words[i + 2 * w].at])
                && (0..2 * w).all(|j| {
                    self.chain.lines[words[i + j].at] == j.is_multiple_of(w)
                        && self.same(&words[i + j], &words[first + j % w])
                })
        };
        let spans: Vec<_> = (0..words.len())
            .filter(|&i| (i + 2 * w <= first || i >= end) && same(i))
            .map(|i| self.original[i + w].from - self.original[i].from)
            .take(16)
            .collect();
        if spans.len() < 3 {
            return None;
        }
        let votes = |interval: u32| {
            spans
                .iter()
                .filter(|d| d.abs_diff(interval) <= interval / 32)
                .count()
        };
        let shortest = times.windows(2).map(|p| p[1] - p[0]).min()?;
        times
            .windows(2)
            .enumerate()
            .map(|(k, p)| (k, p[1] - p[0]))
            .filter(|&(_, period)| {
                (160..=1100).contains(&period) && period > 2 * shortest && votes(period) >= 3
            })
            .max_by_key(|&(_, period)| votes(period))
    }

    pub(super) fn spaced(&self, run: &Run, found: &[(u32, u32)]) -> Option<(Vec<u32>, u32)> {
        let first = run.words.start;
        let end = run.words.end;
        let w = run.width;
        let words = &self.chain.words;
        let old = &self.original[run.words.clone()];
        let times: Vec<_> = old.iter().step_by(w).map(|p| p.from).collect();
        let (k, period) = self.interval(run, &times)?;
        let at = times[k];
        let mut relative = Vec::new();
        for j in 0..w {
            let a = old[k * w + j].from - at;
            let b = old[(k + 1) * w + j].from - times[k + 1];
            if a.abs_diff(b) > 7 || a.max(b) > period * 2 / 3 {
                return None;
            }
            relative.push((a + b) / 2);
        }
        let last = *relative.last()?;
        let lo = words[first]
            .at
            .checked_sub(1)
            .map_or(0, |i| found[i].1.next_multiple_of(2));
        let hi = self.limit(end).checked_sub(last + 10)?;
        if lo > at || hi < at + period || hi - lo > 16 * period {
            return None;
        }
        let rows = &self.sung.acoustic;
        if rows.len() < acoustic::FRAMES {
            return None;
        }
        let patch = |t: u32| {
            let i = (t as usize / 2)
                .saturating_sub(acoustic::FRAMES / 3)
                .min(rows.len() - acoustic::FRAMES);
            acoustic::patch(&rows[i..i + acoustic::FRAMES])
        };
        // Measure the local sound against both calls. A backing beat
        // alone can line up perfectly across an entire instrumental.
        let a = patch(at);
        let b = patch(at + period);
        let agree = |t: u32| {
            let mut x = 0f32;
            let mut y = 0f32;
            for j in (t.saturating_sub(6)..=t + 6).step_by(2) {
                let p = patch(j);
                x = x.max(acoustic::similarity(&a, &p));
                y = y.max(acoustic::similarity(&b, &p));
            }
            (x + y) / 2.
        };
        let mut out = Vec::with_capacity(old.len());
        let mut weakest = 1f32;
        let mut added = false;
        let mut removed = 0f32;
        for &t in &times {
            let phase = t.abs_diff(at) % period;
            if phase.min(period - phase) > period / 20 {
                removed = removed.max(agree(t));
            }
        }
        // Leave silent slots empty. There must be exactly as many
        // distinct calls as printed, including the two known anchors.
        for t in (at - (at - lo) / period * period..=hi).step_by(period as usize) {
            let existing = times.iter().any(|p| p.abs_diff(t) <= period / 20);
            let similarity = agree(t);
            let base = out.len();
            if similarity >= 0.18 {
                let mut soft = false;
                for (j, &rel) in relative.iter().enumerate() {
                    let u = t + rel;
                    let signal = |x: u32| self.strength(x, &words[first + j]);
                    let mut best = u;
                    let mut strength = signal(u);
                    if strength < 1. {
                        // Keep the predicted time on a flat peak.
                        for x in lo.max(u.saturating_sub(5))..=u + 5 {
                            let s = signal(x);
                            if s > strength {
                                best = x;
                                strength = s;
                            }
                        }
                    }
                    if strength < 1. {
                        // A close match to the reference calls can
                        // support one quiet attack. Every other word
                        // still needs its own strong onset.
                        if soft || w < 2 || similarity < 0.5 || strength < 0.9 {
                            break;
                        }
                        soft = true;
                    }
                    out.push(best);
                }
            }
            if out.len() != base + w {
                if existing {
                    return None;
                }
                out.truncate(base);
            } else if !existing {
                weakest = weakest.min(similarity);
                added = true;
            }
        }
        // Every newly located copy must resemble the others more than
        // even the strongest off-beat placement it would replace.
        if out.len() != old.len() || !added || weakest < removed + 0.04 {
            return None;
        }
        Some((out, period))
    }
}
