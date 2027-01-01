//! A repeated response sometimes follows a different last call. Check
//! the voices in the response itself before carrying the pulse across it.
use super::Evidence;
use std::ops::Range;

const COPIES: usize = 4;
const MAX_GROUP: usize = 8;

fn middle(mut x: [i64; COPIES]) -> i64 {
    x.sort_unstable();
    (x[1] + x[2]) / 2
}
impl Evidence<'_> {
    fn response(
        &self,
        times: &[Option<i64>],
        bounds: &[Range<i64>],
        at: usize,
        width: usize,
        budget: &mut usize,
    ) -> Option<Vec<i64>> {
        let start = at - COPIES * width;
        let old = &times[start..at + width];
        if old.contains(&None)
            || self.code(at) == self.code(at - width)
            || self.code(at) == self.code(at - 1)
            || self.code(at - width) == self.code(at - 1)
            || !(1..width).all(|j| self.code(at + j) == self.code(at - width + j))
            || !(start + width..at).all(|i| self.code(i) == self.code(i - width))
        {
            return None;
        }
        let anchors: [usize; COPIES] = std::array::from_fn(|i| start + i * width);
        let get = |j: usize| times[j].unwrap();
        let mut cycle: [i64; COPIES - 1] =
            std::array::from_fn(|i| get(anchors[i + 1]) - get(anchors[i]));
        cycle.sort_unstable();
        let period = cycle[1];
        let gap = get(at) - get(at - width);
        if !(400..=4100).contains(&period)
            || cycle[2] - cycle[0] > period / 6
            || !(period * 3 / 5..=period * 5 / 4).contains(&gap)
        {
            return None;
        }
        let mut result = Vec::with_capacity(width);
        let mut late = 0;
        for j in 1..width {
            let offsets = anchors.map(|a| get(a + j) - get(a));
            let slot = middle(offsets);
            if offsets.iter().any(|d| d.abs_diff(slot) as i64 > period / 6) {
                return None;
            }
            let time = get(at) + slot;
            let drift = get(at + j) - time;
            if !(-70..=period * 5 / 4).contains(&drift) || !bounds[at + j].contains(&time) {
                return None;
            }
            late += usize::from(drift >= 120);
            result.push(time);
        }
        if late < 2 {
            return None;
        }
        // Late features include the surrounding phrase. A drum on every
        // beat is not enough to distinguish a response from its pickup.
        let mut score = |j: usize, t: i64| -> Option<f32> {
            *budget = budget.checked_sub(COPIES)?;
            let sum: f32 = anchors
                .iter()
                .map(|a| self.phrase_match(get(a + j), t))
                .sum();
            Some(sum / COPIES as f32)
        };
        let mut gain = 0.;
        let mut support = 0.;
        for (i, &t) in result.iter().enumerate() {
            let fit = score(i + 1, t)?;
            if fit < 0.22 {
                return None;
            }
            support += fit;
            gain += fit - score(i + 1, get(at + i + 1))?;
        }
        let size = result.len() as f32;
        if support < 0.30 * size || gain < 0.025 * size {
            return None;
        }
        let next = at + width;
        let before = times.get(next).copied().flatten();
        if let Some(t) = before {
            let pickup = get(at) + period;
            if self.code(next) == self.code(start)
                && t - pickup > period / 2
                && t - pickup < 2 * period
                && bounds[next].contains(&pickup)
                && score(0, pickup)? >= 0.36
                && super::super::Onset::at(self.audio, pickup).separator > 0.15
                && pickup > result.last()? + 75
            {
                result.push(pickup);
            } else if t - *result.last()? < 75 {
                return None;
            }
        }
        Some(result)
    }

    pub(in super::super) fn responses(&self, times: &mut [Option<i64>], bounds: &[Range<i64>]) {
        let mut budget = 256usize;
        for at in 3 * COPIES..times.len() {
            let longest = MAX_GROUP.min(at / COPIES).min(times.len() - at);
            for width in 3..=longest {
                if let Some(times_new) = self.response(times, bounds, at, width, &mut budget) {
                    for (dst, t) in times[at + 1..].iter_mut().zip(times_new) {
                        *dst = Some(t);
                    }
                    break;
                }
            }
        }
    }
}

// A different final call may leave a long rest before a familiar answer.
// Only consider a complete pair of later attacks proposed by the word clock.
impl Evidence<'_> {
    pub(in super::super) fn ending(
        &self,
        times: &mut [Option<i64>],
        steps: &[super::super::Step],
        end: i64,
    ) {
        let [.., call, first, last] = steps else {
            return;
        };
        let i = first.word;
        let words = &self.chain.words;
        if last.word + 1 != words.len()
            || call.word + 1 != i
            || i + 1 != last.word
            || words[call.word].line != words[last.word].line
            || self.code(i) == self.code(i + 1)
        {
            return;
        }
        let (Some(a), Some(b)) = (times[i], times[i + 1]) else {
            return;
        };
        if end - b < 1100 {
            return;
        }
        let Some(copies) = self.groups.get(self.code(i)) else {
            return;
        };
        let mut prefix = None;
        let mut donors = [[0; 2]; MAX_GROUP];
        let mut n = 0;
        for &j in copies.iter().rev() {
            if j >= i || self.code(j + 1) != self.code(i + 1) {
                continue;
            }
            // Several different calls can mean the late audio belongs to
            // an omitted verse. Do not follow it past the supplied lyrics.
            if j == 0
                || self.code(j - 1) == self.code(i - 1)
                || prefix.is_some_and(|p| p != self.code(j - 1))
            {
                return;
            }
            prefix = Some(self.code(j - 1));
            if n == MAX_GROUP {
                continue;
            }
            if let (Some(x), Some(y)) = (times[j], times[j + 1]) {
                donors[n] = [x, y];
                n += 1;
            }
        }
        if n < 3 {
            return;
        }
        let late = |choice: &super::super::Choice, t| {
            choice.time - t >= 900 && choice.probability >= 0.01 && choice.score.is_finite()
        };
        let mut result = None;
        for x in first.options[1..].iter().filter(|x| late(x, a)) {
            for y in last.options[1..].iter().filter(|y| late(y, b)) {
                let span = y.time - x.time;
                if end - y.time < 140 || !(80..=1000).contains(&span) || span.abs_diff(b - a) > 400
                {
                    continue;
                }
                let candidate = [x.time, y.time];
                if self.matches_ending(&donors[..n], [a, b], candidate)
                    && result.replace(candidate).is_some()
                {
                    // A second plausible ending makes the timing ambiguous.
                    return;
                }
            }
        }
        if let Some(pair) = result {
            times[i..].copy_from_slice(&pair.map(Some));
        }
    }

    fn matches_ending(&self, donors: &[[i64; 2]], old: [i64; 2], new: [i64; 2]) -> bool {
        let mut score = [[0.; 4]; 2];
        let mut n = 0.;
        for &[a, b] in donors {
            if (b - a).abs_diff(new[1] - new[0]) > 120 {
                continue;
            }
            n += 1.;
            for (j, t) in [a, b].into_iter().enumerate() {
                let r = &mut score[j];
                r[0] += self.phrase_match(t, old[j]);
                r[1] += self.phrase_match(t, new[j]);
                r[2] += self.onset_match(t, old[j]);
                r[3] += self.onset_match(t, new[j]);
            }
        }
        // Both words need stronger evidence at two time scales. A matching
        // drum transient alone should not be enough to move either one.
        n >= 3.
            && score.into_iter().all(|[s, t, u, v]| {
                t >= 0.36 * n && t - s >= 0.08 * n && v >= 0.22 * n && v - u >= 0.04 * n
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::{places, KINDS};
    use super::super::super::{ms, Chain, Choice, Step, Sung, CHOICES};
    use super::Evidence;

    #[test]
    fn the_final_answer_needs_both_attacks_and_an_unambiguous_call() {
        let early = [ms(4 * 158), ms(4 * 166)];
        let late = [ms(4 * 216), ms(4 * 224)];
        let solve = |third: &str, disabled: bool, heard: usize, another: bool| {
            let lyrics = crate::formats::plain(&format!(
                "West wind rises\nWest wind rises\n{third} wind rises\nNorth wind rises"
            ));
            let chain = Chain::of(&lyrics).unwrap();
            let mut song = Sung {
                letters: vec![[-10.; KINDS]; 1200],
                events: vec![[-5.; 2]; 600],
                acoustic: vec![[0; 24]; 600],
                word_features: vec![[0; 192]; 300],
            };
            let mut times = Vec::new();
            for frame in [20, 62, 104, 158] {
                times.extend([frame - 9, frame, frame + 8].map(|t| Some(ms(t * 4))));
            }
            for frame in [20, 62, 104, 216, 260] {
                // Both words have the same rhythm at all three earlier
                // occurrences. The first proposed attack alone is insufficient.
                song.word_features[frame][0] = 42;
                song.word_features[frame + 8][1] = 42;
                let n = if frame < 216 { 2 } else { heard };
                for k in 0..n {
                    song.acoustic[2 * (frame + k * 8)][k] = 48;
                }
            }
            let steps = [9, 10, 11].map(|word| {
                let mut options = [Choice {
                    time: 0,
                    score: f32::NEG_INFINITY,
                    probability: 0.,
                    previous: 0,
                }; CHOICES];
                if word > 9 {
                    options[1] = Choice {
                        time: late[word - 10],
                        score: if disabled { f32::NEG_INFINITY } else { -2. },
                        probability: 0.2,
                        previous: 0,
                    };
                    if another {
                        options[2] = Choice {
                            time: ms(4 * (260 + (word - 10) as u32 * 8)),
                            ..options[1]
                        };
                    }
                }
                Step { word, options }
            });
            let path = vec![(0, 1); chain.codes.len()];
            let found = places(&chain, &song, &path);
            let cues = Evidence::new(&chain, &song, &path, &found);
            cues.ending(&mut times, &steps, ms(1200));
            [times[10].unwrap(), times[11].unwrap()]
        };
        assert_eq!(solve("West", false, 2, false), late);
        assert_eq!(solve("East", false, 2, false), early);
        assert_eq!(solve("West", false, 1, false), early);
        assert_eq!(solve("West", true, 2, false), early);
        assert_eq!(solve("West", false, 2, true), early);
    }
}
