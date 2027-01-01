//! Recover a whole misplaced repeat by comparing independent performances.
//! At least two complete examples must lie outside the region to be moved.
use super::{conflicts, Place, Repetitions, Run};

struct Pattern {
    spacing: Vec<u32>,
    periods: Vec<u32>,
}

fn close(a: &[Place], b: &[Place]) -> bool {
    a.iter()
        .zip(b)
        .all(|(p, q)| (p.from - a[0].from).abs_diff(q.from - b[0].from) <= 7)
}

fn periods(estimate: u32, mut heard: Vec<u32>, shortest: u32) -> Vec<u32> {
    let mut result = vec![estimate];
    heard.sort_unstable();
    let mut clusters = Vec::new();
    for (j, &gap) in heard.iter().enumerate() {
        let n = heard[j..].partition_point(|t| *t <= gap + 7);
        if n >= 2 && (shortest..=1500).contains(&gap) {
            let time = heard[j..j + n].iter().sum::<u32>().div_ceil(n as u32);
            clusters.push((n, time));
        }
    }
    clusters.sort_unstable();
    for (_, t) in clusters.into_iter().rev() {
        if result.iter().all(|u| t.abs_diff(*u) > 3) {
            result.push(t);
            if result.len() == 3 {
                break;
            }
        }
    }
    result
}

impl Repetitions<'_> {
    fn pattern(&self, run: &Run, estimate: u32) -> Option<Pattern> {
        let w = run.width;
        let phrase = &self.chain.words[run.words.start..run.words.start + w];
        let mut next = 0;
        let mut sources = Vec::new();
        let mut adjacent = Vec::new();
        for (i, s) in self.chain.words.windows(w).enumerate() {
            if i < next || !s.iter().zip(phrase).all(|(a, b)| self.same(a, b)) {
                continue;
            }
            if i == next && i != 0 {
                adjacent.push(sources.len());
            }
            next = i + w;
            let outside = next <= run.words.start || i >= run.words.end;
            sources.push((outside, &self.original[i..next]));
            if sources.len() == 32 {
                break;
            }
        }
        if sources.iter().filter(|(outside, _)| *outside).count() < 2 {
            return None;
        }
        let matching = |base: &[Place]| {
            sources
                .iter()
                .filter(|(_, r)| close(r, base))
                .fold((0, 0), |(n, out), (outside, _)| {
                    (n + 1, out + usize::from(*outside))
                })
        };
        let ((count, _), shape) = sources
            .iter()
            .map(|(_, base)| (matching(base), *base))
            .filter(|&((n, other), _)| n >= 3 && other >= 2)
            .max_by_key(|&(size, _)| size)?;
        let mut spacing = vec![0; w];
        for (j, slot) in spacing.iter_mut().enumerate().skip(1) {
            let mut offsets: Vec<_> = sources
                .iter()
                .filter(|(_, s)| close(s, shape))
                .map(|(_, s)| s[j].from - s[0].from)
                .collect();
            offsets.sort_unstable();
            *slot = (offsets[(count - 1) / 2] + offsets[count / 2]).div_ceil(2);
        }
        // Two broken copies can split a period in half. Count the gap
        // only if at least one follows the phrasing used for the offsets.
        let gaps = adjacent
            .into_iter()
            .filter_map(|j| {
                let previous = sources[j - 1].1;
                let next = sources[j].1;
                (close(previous, shape) || close(next, shape))
                    .then_some(next[0].from - previous[0].from)
            })
            .collect();
        let shortest = (spacing[w - 1] + 7).max(w as u32 * 10);
        Some(Pattern {
            spacing,
            periods: periods(estimate, gaps, shortest),
        })
    }

    pub(super) fn other_copies(
        &self,
        run: &Run,
        estimate: u32,
        budget: &mut usize,
    ) -> Option<(Vec<u32>, u32)> {
        let w = run.width;
        if run.form == super::Form::Chant || !(3..=10).contains(&w) {
            return None;
        }
        let Pattern { spacing, periods } = self.pattern(run, estimate)?;
        let old = &self.original[run.words.clone()];
        let words = &self.chain.words[run.words.clone()];
        let lower = run
            .words
            .start
            .checked_sub(1)
            .map_or(0, |j| self.original[j].to);
        let limit = self.limit(run.words.end);
        let old_support = old
            .iter()
            .zip(words)
            .map(|(p, w)| self.strength(p.from, w))
            .sum::<f32>()
            / old.len() as f32;
        let mut best = None;
        let mut top = 0.;
        for duration in periods {
            if duration < spacing[w - 1] + 6 {
                continue;
            }
            let offsets: Vec<_> = (0..old.len())
                .map(|k| spacing[k % w] + duration * (k / w) as u32)
                .collect();
            let Some(upper) = limit.checked_sub(offsets[old.len() - 1] + 6) else {
                continue;
            };
            if upper < lower {
                continue;
            }
            let mut origins: Vec<_> = old
                .iter()
                .zip(&offsets)
                .map(|(p, t)| p.from.saturating_sub(*t))
                .collect();
            origins.sort_unstable();
            let mut next = lower;
            for &base in &origins {
                if origins.iter().filter(|o| base.abs_diff(**o) <= 12).count() < 3 {
                    continue;
                }
                let first = base.saturating_sub(5).max(next);
                let stop = (base + 5).min(upper);
                for at in first..=stop {
                    *budget = budget.checked_sub(old.len())?;
                    let mut votes = 0;
                    let mut score = 0.;
                    let mut sound = 0.;
                    for ((&off, p), word) in offsets.iter().zip(old).zip(words) {
                        let delta = (at + off).abs_diff(p.from);
                        votes += usize::from(delta <= 9);
                        let strength = self.strength(at + off, word);
                        sound += strength;
                        score += strength + 0.65 * (-(delta as f32).powi(2) / 60.).exp()
                            - 0.045 * (delta as f32 / 12.).ln_1p();
                    }
                    sound /= old.len() as f32;
                    if votes < 3 || score <= top || sound < 1.33 || sound < old_support - 0.48 {
                        continue;
                    }
                    let proposed = offsets.iter().map(|&off| at + off).collect::<Vec<_>>();
                    if !self.edges(run, duration, &proposed, 1.) {
                        continue;
                    }
                    top = score;
                    best = Some((proposed, duration));
                }
                next = next.max(stop + 1);
            }
        }
        let (mut times, period) = best?;
        let moved = times
            .iter()
            .zip(old)
            .filter(|(t, p)| t.abs_diff(p.from) > 10)
            .count();
        let whole = times
            .chunks_exact(w)
            .zip(old.chunks_exact(w))
            .any(|(t, ps)| t.iter().zip(ps).all(|(t, p)| t.abs_diff(p.from) > 15));
        if !whole || moved * 4 < old.len() || conflicts(old, &times, w) {
            return None;
        }
        for (t, p) in times.iter_mut().zip(old) {
            if t.abs_diff(p.from) <= 10 {
                *t = p.from;
            }
        }
        Some((times, period))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::{Chain, Sung};

    #[test]
    fn two_broken_phrases_cannot_supply_a_half_time_period() {
        let text = ["silver tree leaf"; 7].join("\n");
        let chain = Chain::of(&crate::formats::plain(&text)).unwrap();
        let mut original = Vec::new();
        for first in [100, 200, 300, 500, 700, 900, 1100] {
            let offsets = if first < 500 {
                [0, 48, 75]
            } else {
                [0, 25, 48]
            };
            for gap in offsets {
                let from = first + gap;
                original.push(Place {
                    from,
                    to: from + 10,
                    heard: -1.,
                });
            }
        }
        let source = Repetitions {
            chain: &chain,
            sung: &Sung::default(),
            original: &original,
            least: -3.,
        };
        let run = Run {
            words: 0..12,
            width: 3,
            form: super::super::Form::Phrase,
        };
        let shape = source.pattern(&run, 200).unwrap();
        assert_eq!(shape.spacing, [0, 25, 48]);
        assert_eq!(shape.periods, [200]);
    }
}
