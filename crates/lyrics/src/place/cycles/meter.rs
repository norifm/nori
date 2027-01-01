//! A singer may answer a call with the same word several times. The
//! spelling cannot distinguish those attacks. Only use a regular pulse
//! when the observed gaps and the sound of each copy agree.
use super::{Place, Repetitions, Run, MAX_PHRASE};

const RESTS: usize = 8;

// Prefer a pulse that explains single gaps, so a fast submultiple that
// happens to fit all the intervals doesn't win by default.
fn subdivision(old: &[Place], period: u32, width: usize) -> Option<usize> {
    let count = old.len() - 1;
    let mut best = None;
    let mut high = 0.39 * count as f32;
    for beats in width..=width + RESTS {
        let step = period as f32 / beats as f32;
        if !(14.0..=86.0).contains(&step) {
            continue;
        }
        let mut quality = 0.;
        let mut hits = 0;
        for pair in old.windows(2) {
            let gap = pair[1].from - pair[0].from;
            let ratio = gap as f32 / step;
            let units = ratio.round().clamp(1., 5.);
            hits += usize::from((gap as f32 - step).abs() <= 4.);
            let weight = if units == 1. { 1. } else { 0.35 };
            quality += (1. - (ratio - units).abs() / 0.31).max(0.) * weight;
        }
        if quality > high && hits * 3 >= count {
            high = quality;
            best = Some(beats);
        }
    }
    best.filter(|n| *n > width)
}

struct Pulse {
    beats: usize,
    period: u32,
    width: usize,
    limit: u32,
}

impl Pulse {
    fn offset(&self, i: usize, rest: usize) -> u32 {
        let beats = i / self.width * self.beats + i % self.width + rest;
        ((beats * self.period as usize + self.beats / 2) / self.beats) as u32
    }
}

impl Repetitions<'_> {
    // When the last call drops its final word, the repeated text can also
    // be parsed as starting in the middle of the preceding response.
    // Keep a partial final copy if the line openings say where it begins.
    fn printed(&self, run: &Run) -> Run {
        let words = &self.chain.words;
        let width = run.width;
        let mut end = run.words.end;
        while end < (run.words.end + width).min(words.len())
            && self.same(&words[end - width], &words[end])
        {
            end += 1;
        }
        let count = |i: usize| {
            (i..end)
                .step_by(width)
                .filter(|&j| self.chain.lines[words[j].at])
                .count()
        };
        let start = run.words.start;
        let last = (start + width - 1).min(end - 3 * width + 1);
        let at = (start..=last)
            .max_by_key(|&j| (count(j), std::cmp::Reverse(j)))
            .unwrap();
        let words = if count(at) >= 3 {
            at..end
        } else {
            run.words.clone()
        };
        Run {
            words,
            width,
            form: super::Form::Phrase,
        }
    }

    // One monotone search over the spare beats. A word gets the same
    // beat in each copy. A long vowel may occupy several, but avoid
    // leaving a rest between two identical calls.
    fn score_bar(&self, run: &Run, pulse: &Pulse, at: u32) -> (f32, [usize; MAX_PHRASE]) {
        let old = &self.original[run.words.clone()];
        let words = &self.chain.words[run.words.clone()];
        let w = run.width;
        let extra = pulse.beats - w;
        let stride = (pulse.period / pulse.beats as u32) as f32;
        let mut score = [f32::NEG_INFINITY; RESTS + 1];
        score[0] = 0.;
        let mut trace = [[0; RESTS + 1]; MAX_PHRASE + 1];
        for (j, back) in trace.iter_mut().enumerate().take(w + 1) {
            let mut next = [f32::NEG_INFINITY; RESTS + 1];
            for h in 0..=extra {
                if j == 0 && h != 0 || j == w && h != extra {
                    continue;
                }
                let mut voice = 0.;
                // The opening carries more information if all the
                // responses are identical.
                let call = j == 0 && words[2..w].iter().all(|other| self.same(&words[1], other));
                let weight = if call { 1.8 } else { 1. };
                if j < w {
                    for i in (j..old.len()).step_by(w) {
                        let t = at + pulse.offset(i, h);
                        if t > pulse.limit {
                            voice = f32::NEG_INFINITY;
                            break;
                        }
                        let distance = t.abs_diff(old[i].from) as f32;
                        let hint = (0.5 - distance / stride).max(0.)
                            - 0.08 * (distance / pulse.period as f32).min(2.);
                        voice += weight * self.strength(t, &words[i]) + hint;
                    }
                }
                for (prev, &p) in score[..=h].iter().enumerate() {
                    let gap = h - prev;
                    let rest = gap.saturating_sub(1) as f32;
                    let delay = if j != 0 && self.same(&words[j - 1], &words[j % w]) {
                        gap as f32 * 2.5
                    } else {
                        0.
                    };
                    let candidate = p + voice - 0.2 * rest * rest - delay;
                    if candidate > next[h] {
                        next[h] = candidate;
                        back[h] = prev;
                    }
                }
            }
            score = next;
        }
        let mut chosen = [0; MAX_PHRASE];
        let mut h = extra;
        for j in (0..w).rev() {
            h = trace[j + 1][h];
            chosen[j] = h;
        }
        (score[extra], chosen)
    }

    pub(super) fn metered(
        &self,
        run: &Run,
        path: &[(u32, u32)],
        period: u32,
        budget: &mut usize,
    ) -> Option<(Run, Vec<u32>)> {
        if run.form == super::Form::Chant || run.width < 3 {
            return None;
        }
        let run = self.printed(run);
        let old = &self.original[run.words.clone()];
        let words = &self.chain.words[run.words.clone()];
        let (width, n) = (run.width, old.len());
        // Require a large slip between corresponding words. Smaller
        // changes often reflect a different delivery of the same line.
        if !words[..width].windows(2).any(|p| self.same(&p[0], &p[1]))
            || !old
                .iter()
                .zip(&old[width..])
                .any(|(a, b)| (b.from - a.from).abs_diff(period) > period / 2)
        {
            return None;
        }
        let beats = subdivision(old, period, width)?;
        let pulse = Pulse {
            beats,
            period,
            width,
            limit: self.limit(run.words.end).checked_sub(6)?,
        };
        let stride = period / beats as u32;
        let mut estimate: Vec<_> = old
            .iter()
            .enumerate()
            .map(|(i, p)| p.from.saturating_sub(i as u32 * period / width as u32))
            .collect();
        estimate.sort_unstable();
        let center = estimate[n / 2];
        // The last real letter is fixed. Its extension through unbroken
        // singing can end as soon as the next word begins.
        let first = words[0]
            .at
            .checked_sub(1)
            .map_or(0, |i| path[i].1.next_multiple_of(2));
        let left = first.max(center.saturating_sub(4 * period / 3));
        let right = pulse
            .limit
            .checked_sub(pulse.offset(n - 1, 0))?
            .min(center + 4 * period / 3);
        if left > right {
            return None;
        }
        let trials = (right - left + 1) as usize;
        let work = n * (beats - width + 1);
        let skip = (trials * work).div_ceil(125_000).clamp(1, 3);
        *budget = budget.checked_sub(trials.div_ceil(skip) * work)?;
        let mut high = f32::NEG_INFINITY;
        let mut best = None;
        let mut scores = Vec::new();
        for at in (left..=right).step_by(skip) {
            let (value, choice) = self.score_bar(&run, &pulse, at);
            scores.push((at, value));
            if value > high {
                high = value;
                best = Some((at, choice));
            }
        }
        let (at, chosen) = best?;
        // A competing phrase a beat away is a reason to keep the original.
        if high < 1.25 * n as f32
            || scores
                .iter()
                .any(|&(t, score)| t.abs_diff(at) > stride * 3 / 5 && high - score < 1.5)
        {
            return None;
        }
        let mut times: Vec<_> = (0..n)
            .map(|i| at + pulse.offset(i, chosen[i % width]))
            .collect();
        let mut moved = 0;
        let mut hits = 0;
        let mut total = 0.;
        for (part, copy) in times.chunks_mut(width).zip(old.chunks(width)) {
            let mut peak = 0_f32;
            for ((t, p), word) in part.iter_mut().zip(copy).zip(words) {
                let strength = self.strength(*t, word);
                total += strength;
                peak = peak.max(strength);
                let d = t.abs_diff(p.from);
                moved += usize::from(d > period / 2);
                hits += usize::from(d < stride / 2);
                if d <= 7 {
                    *t = p.from;
                }
            }
            if peak < 1.4 {
                return None;
            }
        }
        if moved * 3 < width || hits < 4 || hits * 3 > 2 * n || total < 1.22 * n as f32 {
            return None;
        }
        Some((run, times))
    }
    // For a repeated call the spelling supplies no position information.
    // Pool corresponding attacks across the printed lines, but require
    // audible attacks in each copy rather than filling a silent gap.
    pub(super) fn chant(
        &self,
        run: &Run,
        period: u32,
        budget: &mut usize,
    ) -> Option<(Vec<u32>, u32)> {
        let w = run.width;
        let old = &self.original[run.words.clone()];
        let n = old.len();
        let stride = period / w as u32;
        let first = run.words.start;
        let words = &self.chain.words;
        let word = &words[first];
        if run.form != super::Form::Chant
            || !(17..=86).contains(&stride)
            || first > 0 && self.same(&words[first - 1], word)
            || words
                .get(run.words.end)
                .is_some_and(|other| self.same(word, other))
        {
            return None;
        }
        let limit = self.limit(run.words.end);
        let lower = first.checked_sub(1).map_or(0, |k| self.original[k].to);
        let copies = n / w;
        let last = (copies - 1) as u32 * period;
        let mut best = None;
        let mut high = 0.;
        let left = old[0].from.saturating_sub(stride / 2).max(lower);
        let right = (old[0].from + stride / 2).min(limit.checked_sub(last + period - stride)?);
        if left > right {
            return None;
        }
        let folded = |t: u32| {
            (0..copies)
                .map(|k| self.strength(t + k as u32 * period, word))
                .sum::<f32>()
        };
        let stop = limit.checked_sub(last + 6)?;
        let mut cue = Vec::new();
        let start = left;
        for t in left..=stop.min(right + period) {
            *budget = budget.checked_sub(copies)?;
            cue.push(folded(t));
        }
        for at in left..=right {
            let mut relative = [0; MAX_PHRASE];
            relative[0] = at;
            let mut score = cue[(at - start) as usize];
            for (j, selected) in relative.iter_mut().enumerate().take(w).skip(1) {
                let target = at + (period * j as u32 + w as u32 / 2) / w as u32;
                let radius = stride * 2 / 5;
                let mut top = 0.;
                for t in target - radius..=(target + radius).min(stop) {
                    let strength = cue[(t - start) as usize];
                    if strength > top {
                        *selected = t;
                        top = strength;
                    }
                }
                score += top;
            }
            if score <= high
                || relative[..w].windows(2).any(|p| p[1] < p[0] + stride / 2)
                || relative[w - 1] + stride / 2 > at + period
            {
                continue;
            }
            best = Some(
                (0..n)
                    .map(|k| relative[k % w] + period * (k / w) as u32)
                    .collect::<Vec<_>>(),
            );
            high = score;
        }
        let mut times = best?;
        if high < n as f32 * 1.8 || !self.edges(run, period, &times, 1.4) {
            return None;
        }
        let mut moved = 0;
        for (t, p) in times.iter_mut().zip(old) {
            if self.strength(*t, word) < 1.12 {
                return None;
            }
            if t.abs_diff(p.from) <= 7 {
                *t = p.from;
            }
            if t.abs_diff(p.from) > stride / 2 {
                moved += 1;
            }
        }
        (moved >= w).then_some((times, period))
    }
}
