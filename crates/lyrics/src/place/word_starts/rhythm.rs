//! Identical short words can skip a beat and catch up by sharing an attack.
//! Use the pickup and release around other performances to check the count.
//! The original letter path supplies the pulse, independent of the second pass.

use super::{evidence::Evidence, Chain, Word, RATE};
use std::collections::BTreeMap;
use std::ops::Range;

const FRAME: f64 = 1000. / RATE;

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_unstable_by(f64::total_cmp);
    (xs[(xs.len() - 1) / 2] + xs[xs.len() / 2]) * 0.5
}

fn pulse(runs: &[Range<usize>], raw: &[i32]) -> Option<f64> {
    let gaps: Vec<_> = runs
        .iter()
        .flat_map(|r| raw[r.clone()].windows(2).map(|p| p[1] - p[0]))
        .collect();
    // Bell-shaped vote, tolerating about 60 ms of onset uncertainty.
    let mut support = [0; 115];
    for &d in &gaps {
        for t in (d - 5).max(13)..=(d + 5).min(114) {
            support[t as usize] += 6 - d.abs_diff(t);
        }
    }
    let peak = (13..115).rev().max_by_key(|&i| support[i])? as i32;
    let close: Vec<_> = gaps.iter().filter(|&&d| d.abs_diff(peak) <= 4).collect();
    if close.len() < 5 {
        return None;
    }
    let step = close.iter().copied().sum::<i32>() as f64 / close.len() as f64;
    let count = gaps
        .iter()
        .filter(|&&d| (f64::from(d) - step).abs() < 4.)
        .count();
    (count * 5 >= gaps.len() * 2).then_some(step * FRAME)
}

// A rest can shift the whole call. Look for its pickup and release as
// a pair. A match on just one edge or on two beats is ambiguous.
struct Performances<'a> {
    anchors: &'a [f64],
    step: f64,
    before: f64,
    length: usize,
}

impl Performances<'_> {
    fn locate(
        &self,
        span: Range<f64>,
        similarity: &impl Fn(i64, i64) -> f32,
        budget: &mut usize,
    ) -> Option<f64> {
        let Self {
            anchors,
            step,
            before,
            length,
        } = *self;
        let extra = (span.end - span.start) / step - (before + (length + 2) as f64);
        if anchors.len() < 3 || !(-0.6..=8.).contains(&extra) {
            return None;
        }
        let last = (length + 1) as f64 * step;
        let mut candidates = Vec::new();
        for half in 1..=28 {
            let t = span.start + half as f64 * step / 2.;
            if t + last > span.end - step * 0.35 {
                break;
            }
            let mut pickup = 0.;
            let mut release = 0.;
            let mut count = 0.;
            for &base in anchors {
                if base == span.start {
                    continue;
                }
                *budget = budget.checked_sub(2)?;
                let first = base + before * step;
                pickup += similarity(first.round() as i64, t.round() as i64);
                release += similarity((first + last).round() as i64, (t + last).round() as i64);
                count += 1.;
            }
            if count < 2. {
                return None;
            }
            candidates.push((
                (pickup + release) * 0.5 / count,
                pickup.min(release) / count,
                t,
            ));
        }
        candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let &(best, weaker, t) = candidates.first()?;
        let runner_up = candidates
            .iter()
            .find(|(_, _, u)| (t - u).abs() > step * 0.7)?
            .0;
        (weaker >= 0.2 && best >= 0.28 && best - runner_up >= 0.09).then_some(t)
    }
}

struct Pattern<'a> {
    raw: &'a [i32],
    original: &'a [Option<i64>],
    words: &'a [&'a [u8]],
}

impl Pattern<'_> {
    // A weak word outside the call may locate its boundary. Only words the
    // renderer accepted can supply the inside votes or receive new times.
    fn at(&self, i: usize) -> f64 {
        self.original[i].map_or(f64::from(self.raw[i]) * FRAME, |t| t as f64)
    }

    // A final call has no release to check. Match the lead-in to at
    // least two complete calls of the same length and require the pickup
    // to sound more like theirs than either neighboring beat does.
    fn closing(
        &self,
        tail: &Range<usize>,
        earlier: &[&Range<usize>],
        pulse: &Performances<'_>,
        similarity: &impl Fn(i64, i64) -> f32,
        budget: &mut usize,
    ) -> bool {
        let b = tail.start;
        if b < 4 || self.original[b - 4..b - 2].contains(&None) {
            return false;
        }
        let base = self.at(b - 2);
        let at = base + pulse.before * pulse.step;
        let mut count = 0;
        for r in earlier {
            let a = r.start;
            if a < 4
                || r.len() != tail.len()
                || self.words[a - 4..a] != self.words[b - 4..b]
                || self.original[a - 4..a - 2].contains(&None)
            {
                continue;
            }
            let start = self.at(a - 2);
            if (3..=4).any(|k| (self.at(a - k) - start - self.at(b - k) + base).abs() > 100.) {
                continue;
            }
            if *budget < 3 {
                break;
            }
            *budget -= 3;
            let reference = (start + pulse.before * pulse.step).round() as i64;
            let score = |t: f64| similarity(reference, t.round() as i64);
            let here = score(at);
            if here >= 0.4 && here - score(at - pulse.step).max(score(at + pulse.step)) >= 0.12 {
                count += 1;
                if count == 2 {
                    return true;
                }
            }
        }
        false
    }

    fn propose(
        &self,
        runs: &[Range<usize>],
        similarity: impl Fn(i64, i64) -> f32,
        budget: &mut usize,
    ) -> Option<Vec<(usize, i64)>> {
        let n = self.words.len();
        let period = pulse(runs, self.raw)?;
        let mut edges = BTreeMap::new();
        let mut complete = 0;
        for r in runs {
            let (b, c) = (r.start, r.end);
            if b < 2
                || c + 1 >= n
                || self.original[b - 2..=c].contains(&None)
                || self.words[b - 2] == self.words[b - 1]
                || self.words[c] == self.words[c + 1]
            {
                continue;
            }
            complete += 1;
            edges
                .entry((self.words[b - 1], self.words[c]))
                .or_insert_with(Vec::new)
                .push(r);
        }
        let ((in_word, out_word), alike) = edges.into_iter().max_by_key(|(_, v)| v.len())?;
        if alike.len() < 3 || alike.len() * 3 < complete * 2 {
            return None;
        }
        let span = |r: &Range<usize>| self.at(r.end + 1) - self.at(r.start - 2);
        // Count beats with the single-beat estimate. Compare spans
        // directly so a small bias per beat cannot exclude a whole call.
        let typical = median(alike.iter().map(|r| span(r)).collect());
        let beats = (typical / period).round();
        let matched: Vec<_> = alike
            .iter()
            .filter(|r| (span(r) - typical).abs() < 0.56 * period)
            .collect();
        if beats <= 0. || matched.len() < 3 || matched.len() * 3 < alike.len() * 2 {
            return None;
        }
        let step = median(matched.iter().map(|r| span(r)).collect()) / beats;
        let pickup = |r: &Range<usize>| (self.at(r.start - 1) - self.at(r.start - 2)) / step;
        let length = matched.iter().map(|r| r.len()).max()?;
        let before = beats - (length + 2) as f64;
        if !(1.0..=5.).contains(&before) {
            return None;
        }
        let release = median(
            matched
                .iter()
                .map(|r| (self.at(r.end + 1) - self.at(r.end)) / step)
                .collect(),
        );
        // If the letter path has lost the pickup, require three separate
        // acoustic confirmations of the proposed beat instead.
        let steady = median(matched.iter().map(|r| pickup(r)).collect()).round() == before
            && matched
                .iter()
                .filter(|r| (pickup(r) - before).abs() < 0.28)
                .count()
                >= 2
            && (release - 1.).abs() <= 0.47;
        let anchors: Vec<_> = alike
            .iter()
            .filter(|r| r.len() == length && (span(r) / step - beats).abs() <= 0.6)
            .take(6)
            .map(|r| self.at(r.start - 2))
            .collect();
        let matches = Performances {
            anchors: &anchors,
            step,
            before,
            length,
        };
        let mut proposals = Vec::new();
        let (mut spans, mut votes, mut total, mut heard) = (0, 0, 0, 0);
        for r in runs {
            let (b, c) = (r.start, r.end);
            let first = beats - r.len() as f64 - 1.;
            if b < 2
                || self.words[b - 1] != in_word
                || (c < n && self.words[c] != out_word)
                || self.original[b - 2..c].contains(&None)
                || !(1.0..=2.).contains(&(first - before))
            {
                continue;
            }
            let mut interval = step;
            let mut base = self.at(b - 2);
            let mut extra = false;
            let mut confirmed = false;
            if c + 1 < n {
                let elapsed = span(r);
                extra = (elapsed / step - beats).abs() > 0.6;
                if !steady || extra {
                    if self.original[c].is_none() {
                        continue;
                    }
                    let Some(t) = matches.locate(base..base + elapsed, &similarity, budget) else {
                        continue;
                    };
                    if extra {
                        base = t - before * step;
                    } else if (t - base - before * step).abs() < step * 0.4 {
                        confirmed = true;
                    } else {
                        continue;
                    }
                }
                if !extra {
                    interval = 0.75 * step + 0.25 * elapsed / beats;
                }
            } else if !steady
                && (c < n || heard < 3 || !self.closing(r, &alike, &matches, &similarity, budget))
            {
                continue;
            }
            let end = c + usize::from(c < n && self.original[c].is_some());
            let predict = |i: usize| {
                base + interval
                    * if i < b {
                        before
                    } else {
                        first + (i - b) as f64
                    }
            };
            let drift = |i: usize| (self.at(i) - predict(i)).abs() / interval;
            if !extra
                && ((b - 1..end).any(|i| drift(i) > 2.2)
                    || median((b - 1..end).map(drift).collect()) > 1.25)
            {
                continue;
            }
            if !extra {
                spans += 1;
                heard += usize::from(confirmed);
                votes += (b..c).filter(|&i| drift(i) < 0.34).count();
                total += r.len();
            }
            proposals.extend((b - 1..end).map(|i| (i, predict(i).round() as i64)));
        }
        (spans >= 3 && (steady && votes * 10 >= total * 3 || heard >= 3)).then_some(proposals)
    }
}

/// Extrapolate only from two strongly placed calls on lines of their own.
pub(super) fn continuation(
    chain: &Chain,
    before: &[super::Step],
    word: usize,
    current: i64,
    following: i64,
) -> Option<Range<i64>> {
    let [.., a, b] = before else {
        return None;
    };
    if a.word + 1 != b.word || b.word + 1 != word {
        return None;
    }
    let words = &chain.words;
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let single = |i: usize| {
        (i == 0 || words[i - 1].line != words[i].line)
            && (i + 1 == words.len() || words[i].line != words[i + 1].line)
    };
    if !single(word)
        || !single(b.word)
        || !single(a.word)
        || code(&words[a.word]) != code(&words[word])
        || code(&words[b.word]) != code(&words[word])
    {
        return None;
    }
    let peak = |s: &super::Step| {
        let start = s.options[0].time;
        s.options
            .iter()
            .find(|c| c.probability >= 0.60 && start.abs_diff(c.time) <= 250)
            .map(|p| p.time)
    };
    let left = peak(a)?;
    let middle = peak(b)?;
    let period = middle - left;
    let at = middle + period;
    if period < 1000 || at - current < period / 2 || following - at < period / 2 {
        return None;
    }
    let tolerance = 150.min(period / 12);
    Some(at - tolerance..at + tolerance + 1)
}

pub(super) fn propose(
    chain: &Chain,
    raw: &[i32],
    original: &[Option<i64>],
    bounds: &[Range<i64>],
    evidence: &Evidence<'_>,
) -> Vec<Option<i64>> {
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    let mut groups = BTreeMap::new();
    let mut b = 0;
    for run in chain.words.chunk_by(|a, b| code(a) == code(b)) {
        let end = b + run.len();
        if (4..=14).contains(&run.len()) && run[0].len <= 7 {
            groups
                .entry(code(&run[0]))
                .or_insert_with(Vec::new)
                .push(b..end);
        }
        b = end;
    }
    if groups.is_empty() {
        return Vec::new();
    }
    let words: Vec<_> = chain.words.iter().map(code).collect();
    let pattern = Pattern {
        words: &words,
        raw,
        original,
    };
    let mut proposal = vec![None; original.len()];
    for run in groups.values().flatten() {
        if original[run.clone()].contains(&None) {
            continue;
        }
        if let Some(times) = evidence.isolated(run.clone()) {
            for (i, t) in run.clone().zip(times) {
                proposal[i] = Some(t);
            }
        }
    }
    let mut budget = 1200;
    for runs in groups.values().filter(|runs| runs.len() >= 3) {
        if let Some(times) = pattern.propose(runs, |a, b| evidence.onset_match(a, b), &mut budget) {
            for (i, t) in times {
                proposal[i] = Some(t);
            }
        }
    }
    let mut previous = -1;
    for ((time, old), bound) in proposal.iter().zip(original).zip(bounds) {
        let Some(t) = time.or(*old) else { continue };
        if t <= previous || !bound.contains(&t) {
            return Vec::new();
        }
        previous = t;
    }
    proposal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_per_beat_bias_does_not_exclude_a_matching_call() {
        let runs = [2..6, 10..14, 18..22];
        let words = [b"a", b"b", b"c", b"c", b"c", b"c", b"d", b"e"]
            .map(|w| w.as_slice())
            .repeat(3);
        // The rough pulse is about 197 ms. All three performances span
        // seven 205 ms beats, with a slightly longer final release.
        let raw: Vec<_> = (1..=24).map(|i| i * 17).collect();
        let mut times: Vec<_> = (1..=24).map(|i| Some(i * 205)).collect();
        times[23] = Some(24 * 205 + 65);
        let pattern = Pattern {
            raw: &raw,
            original: &times,
            words: &words,
        };
        let result = pattern.propose(&runs, |_, _| 0., &mut 0).unwrap();
        assert!(result.contains(&(4, 5 * 205)));
        assert!(result
            .iter()
            .any(|&(i, t)| i == 20 && t.abs_diff(21 * 205) < 20));
    }

    #[test]
    fn the_pickup_and_release_must_agree_across_performances() {
        let runs = [2..6, 10..14, 18..22];
        let words = [b"a", b"b", b"c", b"c", b"c", b"c", b"d", b"e"]
            .map(|w| w.as_slice())
            .repeat(3);
        let mut raw: Vec<_> = (0..24).map(|i| (i + 1) * 17).collect();
        let expected = (f64::from(raw[20]) * FRAME).round() as i64;
        raw[20] += 12;
        let mut times: Vec<_> = raw
            .iter()
            .map(|&v| Some((f64::from(v) * FRAME).round() as i64))
            .collect();
        let pattern = Pattern {
            raw: &raw,
            original: &times,
            words: &words,
        };
        let changes = pattern.propose(&runs, |_, _| 0., &mut 0).unwrap();
        let &(_, fixed) = changes.iter().find(|&&(i, _)| i == 20).unwrap();
        assert!(fixed.abs_diff(expected) <= 1);
        assert!(pattern.propose(&runs[..2], |_, _| 0., &mut 0).is_none());
        times[23] = Some(times[23].unwrap() + 450);
        assert!(Pattern {
            raw: &raw,
            original: &times,
            words: &words
        }
        .propose(&runs, |_, _| 0., &mut 0)
        .is_none());
        times[23] = Some(times[23].unwrap() - 450);
        times[19] = None;
        assert!(Pattern {
            raw: &raw,
            original: &times,
            words: &words
        }
        .propose(&runs, |_, _| 0., &mut 0)
        .is_none());
    }

    #[test]
    fn closing_call_needs_a_matching_lead_in_and_one_clear_pickup() {
        let runs = [4..8, 14..18, 24..28, 34..38];
        let mut words = [b"a", b"b", b"c", b"d", b"e", b"e", b"e", b"e", b"f", b"g"]
            .map(|w| w.as_slice())
            .repeat(4);
        words.truncate(38);
        // All three letter paths pick the preceding beat. Their first
        // and last attacks still give an unambiguous acoustic match.
        let mut raw: Vec<_> = (0..4)
            .flat_map(|k| [0, 1, 2, 3, 5, 6, 7, 8, 9, 10].map(|i| (16 * k + i + 1) * 20))
            .take(38)
            .collect();
        for t in &mut raw[34..] {
            *t -= 20;
        }
        let ms = |t: i32| (f64::from(t) * FRAME).round() as i64;
        let times: Vec<_> = raw.iter().map(|&t| Some(ms(t))).collect();
        let pickup = |k| ms((k * 16 + 5) * 20);
        let release = |k| ms((k * 16 + 10) * 20);
        let moved = |text: &[&[u8]], competing: bool| {
            let sound = |_: i64, t: i64| {
                let heard = (0..3).any(|k| t.abs_diff(pickup(k)) < 5 || t.abs_diff(release(k)) < 5)
                    || t.abs_diff(pickup(3)) < 5
                    || competing && t.abs_diff(ms(raw[33])) < 5;
                if heard {
                    0.8
                } else {
                    0.
                }
            };
            let pattern = Pattern {
                words: text,
                raw: &raw,
                original: &times,
            };
            pattern
                .propose(&runs, sound, &mut 1200)
                .unwrap()
                .into_iter()
                .find(|&(i, _)| i == 33)
                .map(|p| p.1)
        };
        assert!(moved(&words, false).unwrap().abs_diff(pickup(3)) < 5);
        assert!(moved(&words, true).is_none());
        words[30] = b"x";
        assert!(moved(&words, false).is_none());
    }

    #[test]
    fn a_longer_rest_needs_two_matching_notes_on_a_unique_beat() {
        let runs = [2..6, 10..14, 18..22, 26..30];
        let words = [b"a", b"b", b"c", b"c", b"c", b"c", b"d", b"e"]
            .map(|w| w.as_slice())
            .repeat(4);
        let mut raw: Vec<_> = (0..4)
            .flat_map(|k| [0, 2, 3, 4, 5, 6, 7, 8].map(|i| (16 * k + i + 1) * 20))
            .collect();
        raw[31] += 60;
        let ms = |t: i32| (f64::from(t) * FRAME).round() as i64;
        let times: Vec<_> = raw.iter().map(|&t| Some(ms(t))).collect();
        let pattern = Pattern {
            words: &words,
            raw: &raw,
            original: &times,
        };
        let moved = |sound: &dyn Fn(i64, i64) -> f32| {
            let changes = pattern.propose(&runs, sound, &mut 1200).unwrap();
            changes.into_iter().find(|&(i, _)| i == 25).map(|p| p.1)
        };
        let pickup = ms(raw[24] + 4 * 20);
        let release = ms(raw[24] + 9 * 20);
        let matching = |_: i64, b: i64| {
            if pickup.abs_diff(b) < 5 || release.abs_diff(b) < 5 {
                0.8
            } else {
                0.
            }
        };
        assert!(moved(&matching).unwrap().abs_diff(pickup) < 5);
        assert!(moved(&|_, _| 0.).is_none());
        assert!(moved(&|_, _| 0.8).is_none());
        assert!(moved(&|_, b| if pickup.abs_diff(b) < 5 { 0.8 } else { 0. }).is_none());
        assert!(pattern
            .propose(&runs, matching, &mut 0)
            .unwrap()
            .iter()
            .all(|(i, _)| *i < 24));
    }
}
