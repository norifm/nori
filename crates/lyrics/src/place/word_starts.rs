//! Refine a plain-text alignment after its existing evidence and repair checks.
//! Resolve accepted words first. Estimate the gaps only after verified repairs.
mod calls;
mod evidence;
mod gaps;
mod network;
mod rhythm;

use self::network::{Clock, Query};
use super::{fragments, ms, returns, Chain, LyricLine, LyricWord, Sung, Word, RATE};
use std::ops::Range;

const TICK: f32 = (4. * 1000. / RATE) as f32;
const CHOICES: usize = 6;
// About five seconds on either side, plus time context for the filters.
const WIDTH: usize = 272;
const KEEP: usize = 224;

#[derive(Clone, Copy)]
struct Choice {
    time: i64,
    score: f32,
    probability: f32,
    previous: usize,
}

impl Choice {
    fn discount(&mut self, penalty: f32) {
        self.score -= penalty;
        self.probability *= (-penalty).exp();
    }
}

struct Step {
    word: usize,
    options: [Choice; CHOICES],
}

#[derive(Clone, Copy)]
struct Onset {
    separator: f32,
    voice: f32,
}
impl Onset {
    fn at(sung: &Sung, time: i64) -> Self {
        let frame = (time as f64 * RATE / 1000.).round() as usize;
        let t = frame / 2;
        let nearby = &sung.events[t.saturating_sub(4)..(t + 5).min(sung.events.len())];
        let peak = |k: usize| {
            nearby
                .iter()
                .map(|row| row[k])
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let space = sung.letters[frame.saturating_sub(6)..(frame + 7).min(sung.letters.len())]
            .iter()
            .map(|r| r[super::SPACE as usize])
            .fold(f32::NEG_INFINITY, f32::max);
        Self {
            separator: space.exp(),
            voice: peak(0).min(peak(1)),
        }
    }

    fn lost(self, alternative: Self, letters: usize, room: i64) -> bool {
        // A well-separated long word with room for its letters needs a
        // real attack earlier in the gap before it can move into it.
        letters >= 6
            && room >= letters as i64 * 50
            && self.separator > 0.55
            && self.voice > 1.4
            && alternative.separator < 0.30
            && alternative.voice < 0.75
    }
}

fn distance_cost(delta: f32) -> f32 {
    0.6 * (delta / 400.).ln_1p()
}

fn move_cost(delta: f32) -> f32 {
    (delta / 130.).min(1.) + distance_cost(delta)
}

#[derive(Clone, Copy, Default)]
struct Peak {
    time: i64,
    probability: f32,
}

struct Distribution {
    p: [f32; KEEP],
    mass: [f32; KEEP],
    total: f32,
}

impl Distribution {
    fn new(band: &[[f32; 2]]) -> Self {
        let high = band.iter().map(|x| x[0]).fold(f32::NEG_INFINITY, f32::max);
        let mut p = [0f32; KEEP];
        let mut total = 0.;
        for (v, x) in p.iter_mut().zip(band) {
            *v = (x[0] - high).exp();
            total += *v;
        }
        let mut mass = [0f32; KEEP];
        for (i, v) in mass.iter_mut().enumerate() {
            *v = p[i.saturating_sub(2)..(i + 3).min(KEEP)]
                .iter()
                .sum::<f32>()
                / total;
        }
        Self { p, mass, total }
    }

    fn take(&mut self, origin: i32, band: &[[f32; 2]]) -> Option<Peak> {
        let Self { p, mass, .. } = self;
        let peak = (0..KEEP)
            .rev()
            .max_by(|&a, &b| mass[a].total_cmp(&mass[b]))
            .unwrap();
        let prob = mass[peak];
        if prob < 0.0002 {
            return None;
        }
        mass[peak.saturating_sub(4)..(peak + 5).min(KEEP)].fill(-1.);
        let mut center = 0.;
        let mut weight = 0.;
        for k in peak.saturating_sub(2)..(peak + 3).min(KEEP) {
            center += p[k] * (k as f32 + 0.65 * band[k][1].clamp(-2., 2.));
            weight += p[k];
        }
        let time = ((origin as f32 + center / weight) * TICK).round() as i64;
        Some(Peak {
            time,
            probability: prob,
        })
    }
}

fn candidates(
    origin: i32,
    band: &[[f32; 2]],
    start: i64,
    raw: i32,
    sung: &Sung,
    allowed: &Range<i64>,
    pulse: Option<Range<i64>>,
) -> ([Choice; CHOICES], Option<f32>) {
    let mut distribution = Distribution::new(band);
    let Distribution {
        ref p,
        ref mass,
        total,
    } = distribution;
    let stay = ((start as f32 / TICK).round() as i32 - origin).clamp(0, KEEP as i32 - 1) as usize;
    let mut options = [Choice {
        time: start,
        score: f32::NEG_INFINITY,
        probability: 0.,
        previous: 0,
    }; CHOICES];
    options[0].probability = mass[stay].max(0.0002);
    options[0].score = options[0].probability.ln();
    // The grid was centered on the original letters. A separate repair
    // takes precedence unless it has almost no support and the model
    // identifies a single nearby attack.
    let repaired = (start as f32 - raw as f32 * TICK / 4.).abs() > 55.;
    if repaired && mass[stay] > 0.05 {
        return (options, None);
    }
    // A broad score peak can straddle two grid cells. For fine timing,
    // measure the center of the probability near the letter boundary.
    // Leave independently repaired words out of the estimate.
    let mut offset = None;
    if !repaired {
        let mut around = 0.;
        let mut weighted = 0.;
        for k in stay.saturating_sub(6)..(stay + 7).min(KEEP) {
            let frame = (origin + k as i32) as f32 + 0.65 * band[k][1].clamp(-2., 2.);
            let delta = frame * TICK - start as f32;
            if delta.abs() < 4. * TICK {
                around += p[k];
                weighted += p[k] * delta;
            }
        }
        if around >= total * (2. / 3.) {
            offset = Some(weighted / around);
        }
    }
    let clear = Onset::at(sung, start).voice > 0.6;
    let minimum = (1.6 * options[0].probability).max(0.30);
    for slot in &mut options[1..] {
        let Some(Peak {
            time,
            probability: prob,
        }) = distribution.take(origin, band)
        else {
            break;
        };
        let delta = start.abs_diff(time) as f32;
        if delta < 80. || !allowed.contains(&time) || repaired && (delta > 1100. || prob < 0.6) {
            continue;
        }
        // An early repeat in a sustained note can leave a whole rest
        // assigned to the next word. Let a stronger, on-beat attack
        // compete without a distance penalty in that case.
        let measured = prob >= minimum
            && pulse.as_ref().is_some_and(|p| p.contains(&time))
            && Onset::at(sung, time).separator >= 0.10;
        if delta > 4000. && !measured {
            continue;
        }
        let score = if measured {
            prob.ln()
        } else {
            prob.ln() - move_cost(delta)
        };
        // An isolated peak in the word model can land on an instrumental
        // attack or on the release of a sustained vowel. A clear sung onset
        // needs stronger evidence to move to such a weak alternative.
        let target = Onset::at(sung, time);
        *slot = Choice {
            time,
            score,
            probability: prob,
            previous: 0,
        };
        if !measured && clear && target.voice < 0. && target.separator < 0.25 {
            slot.discount((delta / 210.).min(1.));
        }
    }
    (options, offset)
}

// An earlier proposal can steal a pickup and leave a strong word attack
// unassigned. Check the original neighbors before the joint search changes
// them. Late alternatives do not compete for the preceding attack.
fn protect(chain: &Chain, sung: &Sung, steps: &mut [Step]) {
    let duration = ms(sung.letters.len() as u32);
    for i in 0..steps.len() {
        let current = steps[i].options[0].time;
        let previous = if i > 0 {
            steps[i - 1].options[0].time
        } else {
            0
        };
        let following = steps.get(i + 1).map_or(duration, |s| s.options[0].time);
        let old = Onset::at(sung, current);
        // A pause leaves room for a second attack without crowding the
        // next word. Reduce the distance penalty when the stronger peak
        // has both a vocal attack and a comparable word separator.
        let left = current - previous;
        let right = following - current;
        let word = steps[i].word;
        if left.min(right) >= 300
            && left.max(right) >= 1000
            && i > 0
            && steps[i - 1].word + 1 == word
            && steps.get(i + 1).map_or(chain.words.len(), |s| s.word) == word + 1
        {
            for next in &mut steps[i].options[1..] {
                if next.probability < 0.65
                    || next.time - previous < 400
                    || following - next.time < 400
                    || !(300..=1000).contains(&next.time.abs_diff(current))
                {
                    continue;
                }
                let alternative = Onset::at(sung, next.time);
                if alternative.voice > 0.
                    && alternative.separator >= (old.separator * 0.65).max(0.06)
                {
                    next.score += 0.8;
                }
            }
        }
        if old.separator < 0.30 || old.voice < 1. {
            continue;
        }
        let letters = chain.words[steps[i].word].len - 1;
        for next in steps[i].options[1..]
            .iter_mut()
            .filter(|x| x.score.is_finite() && x.time < current)
        {
            let target = Onset::at(sung, next.time);
            let jump = current - next.time;
            if target.separator > 0.30 && target.voice > 1. {
                if next.time <= previous && current - previous <= 300 {
                    // Passing a nearby boundary needs more than a second separator.
                    next.discount((jump as f32 / 210.).min(1.));
                } else if jump > 300
                    && (0..300).contains(&(next.time - previous))
                    && following - current <= 450
                {
                    // Preserve a rest before a fast group of words.
                    next.discount(3.);
                }
            } else if jump > 300 && old.lost(target, letters, following - current) {
                next.discount(2.);
            }
        }
    }
}

fn ordered(
    chain: &Chain,
    starts: &mut [Option<i64>],
    steps: &mut [Step],
    context: &[[f32; 8]],
    support: &mut [f32],
) {
    if steps.is_empty() {
        return;
    }
    let gaps: Vec<_> = steps
        .windows(2)
        .map(|p| p[1].options[0].time - p[0].options[0].time)
        .collect();
    for i in 1..steps.len() {
        let (before, after) = steps.split_at_mut(i);
        let last = &before[i - 1];
        let now = &mut after[0];
        let gap = gaps[i - 1];
        let mut expected = 190.min(48 + 22 * (chain.words[last.word].len as i64 - 1));
        if context[last.word][6] > 0. || context[last.word][7] > 0. {
            // Identically spelled neighbors compete for the same attack.
            // Discourage bunching them closer than the surrounding phrase.
            let mut local = gaps[i.saturating_sub(9)..(i + 7).min(gaps.len())].to_vec();
            local.sort_unstable();
            let pace = (local[(local.len() - 1) / 2] + local[local.len() / 2]) as f32 * 0.5;
            expected = expected.max((0.65 * pace).min(280.) as i64);
        }
        let expected = expected.min(gap);
        let original = now.options[0];
        let displaced = now.word == last.word + 1
            && gap >= 1000
            && original.probability < 0.1
            && last.options[0].probability < 0.1;
        for next in now.options.iter_mut().filter(|x| x.score.is_finite()) {
            let mut best = f32::NEG_INFINITY;
            for (prev, candidate) in last.options.iter().enumerate() {
                let elapsed = next.time - candidate.time;
                if elapsed < gap.min(50) {
                    continue;
                }
                let mut score =
                    candidate.score - 4. * (1. - elapsed as f32 / expected as f32).clamp(0., 1.);
                // Two later peaks can agree that the first word belongs
                // on the attack previously assigned to its neighbor.
                if displaced
                    && next.probability >= 0.5
                    && candidate.probability >= 0.5
                    && candidate.time.abs_diff(original.time) <= 110
                    && (120..=900).contains(&(next.time - original.time))
                {
                    // Price the transfer as a one-second jump even if
                    // the earlier gap included a much longer rest.
                    let d = candidate.time.abs_diff(last.options[0].time) as f32;
                    score += (distance_cost(d) - distance_cost(1000.)).max(0.);
                }
                // When several words move one attack earlier together,
                // charge once for the shift. Each following word still
                // needs its own strong peak at the previous word's start.
                if now.word == last.word + 1
                    && (125..=600).contains(&gap)
                    && (elapsed - gap).abs() <= 80
                    && candidate.time < last.options[0].time
                    && candidate.probability >= 0.01
                    && original.probability < 0.22
                    && next.probability >= 0.7
                    && next.time.abs_diff(last.options[0].time) <= 80
                {
                    score += move_cost(next.time.abs_diff(original.time) as f32);
                }
                if score > best {
                    best = score;
                    next.previous = prev;
                }
            }
            next.score += best;
        }
    }
    let last = &steps.last().unwrap().options;
    let mut i = (0..CHOICES)
        .rev()
        .max_by(|&a, &b| last[a].score.total_cmp(&last[b].score))
        .unwrap();
    for step in steps.iter().rev() {
        let picked = step.options[i];
        starts[step.word] = Some(picked.time);
        support[step.word] = picked.probability;
        i = picked.previous;
    }
}

fn context(chain: &Chain) -> Vec<[f32; 8]> {
    let mut result = vec![[0.; 8]; chain.words.len()];
    let lengths: Vec<_> = chain
        .words
        .chunk_by(|a, b| a.line == b.line)
        .map(|p| p.len())
        .collect();
    if lengths.len() >= 3
        && lengths[..lengths.len() - 1]
            .iter()
            .filter(|&&n| n == lengths[0])
            .count()
            * 100
            < (lengths.len() - 1) * 85
    {
        let mut at = 0;
        for n in lengths {
            for j in 0..n {
                let flags = [true, j == 0, j + 1 == n, j < 2, j + 2 >= n, n <= 3];
                for (value, flag) in result[at + j].iter_mut().zip(flags) {
                    *value = flag as u8 as f32;
                }
            }
            at += n;
        }
    }
    let code = |w: &Word| &chain.codes[w.at..w.at + w.len];
    for (i, pair) in chain.words.windows(2).enumerate() {
        if code(&pair[0]) == code(&pair[1]) {
            result[i][7] = 1.;
            result[i + 1][6] = 1.;
        }
    }
    result
}

fn groups(line: &LyricLine) -> impl Iterator<Item = &[LyricWord]> {
    line.words.chunk_by(|a, b| a.end == b.start)
}

struct Alignment {
    time: Vec<Option<i64>>,
    bounds: Vec<Range<i64>>,
}

// Weak lines carry rough estimates from the first pass. Their neighbors
// can correct a boundary but cannot jump over a whole line.
fn alignment(chain: &Chain, lines: &[LyricLine], duration: i64) -> Option<Alignment> {
    let n = chain.words.len();
    let mut time = Vec::with_capacity(n);
    let mut bounds = vec![0..duration; n];
    let mut input = lines.iter();
    let mut previous = -1;
    let mut lower = 0;
    let mut section = 0;
    for words in chain.words.chunk_by(|a, b| a.line == b.line) {
        let line = input.next()?;
        let limit = time.len() + words.len();
        if line.words.is_empty() {
            let room = (line.end_ms - line.start_ms).clamp(0, 2000);
            for b in &mut bounds[section..time.len()] {
                b.end = (line.start_ms + room).min(duration);
            }
            section = limit;
            lower = (line.end_ms - room / 3).max(0);
            time.resize(limit, None);
            continue;
        }
        let mut spans = groups(line);
        for _ in words {
            let t = spans.next()?[0].start_ms;
            if t <= previous || t >= duration {
                return None;
            }
            bounds[time.len()].start = lower.min(t);
            time.push(Some(t));
            previous = t;
        }
        if spans.next().is_some() {
            return None;
        }
    }
    if previous < 0 || input.next().is_some() {
        return None;
    }
    // A previous repair may already overlap the rough cue. Preserve its
    // original start as a legal choice, without increasing the overlap.
    for (b, t) in bounds.iter_mut().zip(&time) {
        if let Some(t) = t {
            b.end = b.end.max(t + 1);
        }
    }
    Some(Alignment { time, bounds })
}

fn refit(
    sung: &Sung,
    chain: &Chain,
    path: &mut [(u32, u32)],
    i: usize,
    start: i64,
    deadline: i64,
    old: i64,
) -> Option<i64> {
    let frame = |time: i64| (time as f64 * RATE / 1000.).round() as u32;
    let at = frame(start);
    let stop =
        frame(old.clamp(start + 900, start + 4500).min(deadline)).min(sung.letters.len() as u32);
    let word = &chain.words[i];
    if stop <= at + word.len as u32 {
        return None;
    }
    if word.at > 0 {
        path[word.at - 1].1 = 0;
    }
    if !returns::place_at(chain, sung, path, i, &[at], stop, 0) {
        return None;
    }
    let last = path[word.at + word.len - 1].1;
    // Bound the letter search separately. A vowel can continue past its
    // window, but never past a rest or the next word.
    Some(sustained_until(sung, last, deadline))
}

fn sustained_until(sung: &Sung, last: u32, deadline: i64) -> i64 {
    // A continuous vowel may reach a deadline between two frames.
    let limit = (deadline as f64 * RATE / 1000.).ceil() as u32;
    ms(super::voiced_end(sung, last, limit.min(sung.letters.len() as u32))).min(deadline)
}

// Keep rough cues in their original order between the corrected neighbors.
// If the available interval changes, retain the spacing within the passage.
// Leave individual estimates to the final pass, after checking repeats.
fn accommodate(
    chain: &Chain,
    lines: &mut [LyricLine],
    starts: &[Option<i64>],
    limits: &mut [i64],
    duration: i64,
) -> bool {
    let mut changes = Vec::new();
    let mut count = chain
        .words
        .chunk_by(|a, b| a.line == b.line)
        .map(|w| w.len());
    let mut base = 0;
    for block in lines.chunk_by_mut(|a, b| a.words.is_empty() == b.words.is_empty()) {
        let first = base;
        base += count.by_ref().take(block.len()).sum::<usize>();
        if !block[0].words.is_empty() {
            continue;
        }
        let left = first.checked_sub(1).and_then(|i| starts[i]);
        let right = starts.get(base).copied().flatten().unwrap_or(duration);
        let old = block[0].start_ms;
        let mut start = old;
        if let Some(t) = left {
            if t >= start {
                start = t + ((right - t) / (1 + (base - first) as i64)).clamp(1, 200);
            }
            limits[first - 1] = start;
        }
        let span = block.last().unwrap().end_ms - old;
        let available = span.min(right - start);
        if available < (base - first) as i64 {
            return false;
        }
        if start == old && available == span {
            continue;
        }
        if span <= 0 || available < (span / 2).clamp(1, 800 * block.len() as i64) {
            return false;
        }
        let scale = |t: i64| start + (t - old) * available / span;
        let mut previous = start;
        for line in block {
            let from = scale(line.start_ms);
            let to = scale(line.end_ms);
            if from < previous || to <= from || to > right {
                return false;
            }
            previous = to;
            changes.push((line, from, to));
        }
    }
    for (line, start, end) in changes {
        line.start_ms = start;
        line.end_ms = end;
    }
    true
}

// Retry a rejected fit once. Back up only the starts that moved into a rough
// cue and any neighbors they would cross when restored. The original starts
// are ordered, so each walk stops at the next independent correction.
fn reserve_cues(
    chain: &Chain,
    lines: &[LyricLine],
    original: &[Option<i64>],
    starts: &mut [Option<i64>],
) {
    let mut at = 0;
    for (line, words) in lines.iter().zip(chain.words.chunk_by(|a, b| a.line == b.line)) {
        let first = at;
        at += words.len();
        if !line.words.is_empty() {
            continue;
        }
        let mut left = line.start_ms;
        for i in (0..first).rev() {
            let (Some(t), Some(old)) = (starts[i], original[i]) else { break };
            if t < left || t <= old {
                break;
            }
            starts[i] = Some(old);
            left = old;
        }
        let mut right = line.end_ms;
        for i in at..starts.len() {
            let (Some(t), Some(old)) = (starts[i], original[i]) else { break };
            if t >= right || t >= old {
                break;
            }
            starts[i] = Some(old);
            // Consecutive starts must be strictly increasing.
            right = old + 1;
        }
    }
}

pub(super) fn update(
    sung: &Sung,
    chain: &Chain,
    lines: &mut [LyricLine],
    starts: &[Option<i64>],
) -> bool {
    let mut path = vec![(0u32, 0u32); chain.codes.len()];
    let mut next = ms(sung.letters.len() as u32);
    let mut limits = vec![0; starts.len()];
    for (i, &time) in starts.iter().enumerate().rev() {
        limits[i] = next;
        if let Some(t) = time {
            next = t;
        }
    }
    if !accommodate(
        chain,
        lines,
        starts,
        &mut limits,
        ms(sung.letters.len() as u32),
    ) {
        return false;
    }
    let mut base = starts.len();
    let mut following = None;
    for (line, words) in lines
        .iter_mut()
        .rev()
        .zip(chain.words.chunk_by(|a, b| a.line == b.line).rev())
    {
        base -= words.len();
        if line.words.is_empty() {
            following = None;
            continue;
        }
        // A later correction to the next attack can reveal the rest of a
        // held note. Only release an end that touched the old boundary.
        for (i, parts) in (base..base + words.len()).rev().zip(
            line.words.chunk_by_mut(|a, b| a.end == b.start).rev(),
        ) {
            let from = parts[0].start_ms;
            let last = parts.last_mut().unwrap();
            if Some(last.end_ms) == following && last.end_ms < limits[i]
                && starts[i].is_some_and(|t| t.abs_diff(from) <= 64)
            {
                let frame = (last.end_ms as f64 * RATE / 1000.).round() as u32;
                last.end_ms = last.end_ms.max(sustained_until(sung, frame, limits[i]));
                if i + 1 == base + words.len() {
                    line.end_ms = last.end_ms;
                }
            }
            following = Some(from);
        }
        if groups(line).enumerate().all(|(j, parts)| {
            starts[base + j] == Some(parts[0].start_ms)
                && parts.last().unwrap().end_ms <= limits[base + j]
        }) {
            continue;
        }
        let mut new = Vec::with_capacity(line.words.len());
        for (j, old) in groups(line).enumerate() {
            let i = base + j;
            let w = &words[j];
            let start = starts[i].unwrap();
            let limit = limits[i];
            let last = old.last().unwrap();
            let stop = last.end_ms.min(limit);
            // Preserve a reliable syllable split across small corrections
            // when the new first and last syllables still have room.
            if start.abs_diff(old[0].start_ms) <= 64
                && start < stop
                && last.start_ms < stop
                && old.get(1).is_none_or(|v| v.start_ms > start)
            {
                let first = new.len();
                new.extend_from_slice(old);
                new[first].start_ms = start;
                new.last_mut().unwrap().end_ms = stop;
                continue;
            }
            let until = refit(sung, chain, &mut path, i, start, limit, last.end_ms);
            let end_ms = until.filter(|&t| t > start).unwrap_or_else(|| {
                let prior = (start + (last.end_ms - old[0].start_ms).max(50)).min(limit);
                if prior <= start + 1800 {
                    return prior;
                }
                let at = ((start + 1800) as f64 * RATE / 1000.).round() as u32;
                sustained_until(sung, at, prior)
            });
            let word = LyricWord {
                start_ms: start,
                end_ms,
                start: old[0].start,
                end: last.end,
            };
            if until.is_some_and(|t| t > start) {
                fragments(
                    &mut new,
                    sung,
                    &line.text[w.from..w.to],
                    &path[w.at + 1..w.at + w.len],
                    word,
                );
            } else {
                new.push(word);
            }
        }
        line.words = new;
        line.start_ms = line.words[0].start_ms;
        line.end_ms = line.words.last().unwrap().end_ms;
    }
    true
}

// Estimate the usual lag between a letter boundary and the narrower
// acoustic peak on this recording. Keep that lag when nudging outliers.
fn refine_offsets(
    starts: &mut [Option<i64>],
    original: &[Option<i64>],
    bounds: &[Range<i64>],
    offsets: &[Option<f32>],
    support: &[f32],
) {
    let mut lags: Vec<_> = offsets
        .iter()
        .zip(original)
        .zip(&*starts)
        .filter_map(|((&v, old), now)| if now == old { v } else { None })
        .collect();
    if lags.len() < 16 {
        return;
    }
    let n = lags.len() / 2;
    let lag = *lags.select_nth_unstable_by(n, f32::total_cmp).1;
    let mut previous = 0;
    for i in 0..starts.len() {
        let Some(t) = starts[i] else { continue };
        let left = t - previous;
        previous = t;
        if original[i] != Some(t) {
            continue;
        }
        let Some(offset) = offsets[i] else { continue };
        let delta = offset - lag;
        // Don't advance an already well-supported attack into the preceding word.
        if delta.abs() <= TICK || delta < 0. && support[i] >= 0.5 {
            continue;
        }
        let following = starts[i + 1..]
            .iter()
            .flatten()
            .copied()
            .next()
            .unwrap_or(bounds[i].end);
        if left <= 0 || following <= t {
            continue;
        }
        let limit = |space| 80.min(2 * space / 5);
        let change = ((delta * 0.85).round() as i64).clamp(-limit(left), limit(following - t));
        if bounds[i].contains(&(t + change)) {
            previous = t + change;
            starts[i] = Some(previous);
        }
    }
}

// Use the center of the neural peak for timing between clock ticks.
// Keep earlier repairs and disputed starts intact.
fn center(
    starts: &mut [Option<i64>],
    original: &[Option<i64>],
    bounds: &[Range<i64>],
    offsets: &[Option<f32>],
    support: &[f32],
) {
    for i in 0..starts.len().saturating_sub(1) {
        let previous = if i == 0 { Some(0) } else { starts[i - 1] };
        let (Some(left), Some(t), Some(right), Some(d)) =
            (previous, starts[i], starts[i + 1], offsets[i])
        else {
            continue;
        };
        if original[i] != Some(t) || support[i] < 0.5 || d.abs() > 2. * TICK {
            continue;
        }
        // A long gap can mean either a held note or silence. Require
        // 95% of the probability near the start and stay within one tick.
        if right - t > 1000 && (support[i] < 0.95 || d.abs() > TICK) {
            continue;
        }
        // Keep room for both neighbors and stay inside the range where
        // the renderer can preserve the original syllable splits.
        let limit = |space| 64.min(2 * space / 5);
        let delta = ((d * 0.9).round() as i64).clamp(-limit(t - left), limit(right - t));
        if bounds[i].contains(&(t + delta)) {
            starts[i] = Some(t + delta);
        }
    }
}

pub(super) fn place_all(chain: &Chain, sung: &Sung, found: &[(u32, u32)], lines: &mut [LyricLine]) {
    refine(chain, sung, found, lines).fill(chain, sung, found, lines);
}

pub(super) fn refine(chain: &Chain, sung: &Sung, found: &[(u32, u32)], lines: &mut [LyricLine]) -> gaps::Alternatives {
    let mut gaps = gaps::Alternatives::default();
    let n = sung.events.len();
    if n == 0
        || n != sung.acoustic.len()
        || sung.letters.len() != 2 * n
        || sung.word_features.len() != n.div_ceil(2)
        || n > (RATE * 600.) as usize
        || chain.words.len() > 3000
    {
        return gaps;
    }
    let duration = ms(sung.letters.len() as u32);
    let Some(Alignment { mut time, bounds }) = alignment(chain, lines, duration) else {
        return gaps;
    };
    let heard = super::places(chain, sung, found);
    let evidence = evidence::Evidence::new(chain, sung, found, &heard);
    let bits = context(chain);
    let text: Vec<_> = chain
        .words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let spelling = &chain.codes[w.at + 1..w.at + w.len];
            let mut letters = [0u8; 16];
            if spelling.len() <= 16 {
                letters[..spelling.len()].copy_from_slice(spelling);
            } else {
                letters[..8].copy_from_slice(&spelling[..8]);
                letters[8..].copy_from_slice(&spelling[spelling.len() - 8..]);
            }
            Query {
                letters,
                context: bits[i],
                start: heard[i].from as i32,
            }
        })
        .collect();
    let mut steps = Vec::with_capacity(time.len());
    let mut support = vec![0.; time.len()];
    let mut offsets = vec![None; time.len()];
    let mut missing = if time.contains(&None) {
        vec![Peak::default(); time.len()]
    } else {
        Vec::new()
    };
    Clock::load().predict(sung, &text, &evidence, |i, start, scores| {
        if let Some(t) = time[i] {
            let next = time.get(i + 1).copied().unwrap_or(Some(duration));
            let pulse = next.and_then(|end| rhythm::continuation(chain, &steps, i, t, end));
            let (options, offset) =
                candidates(start, scores, t, text[i].start, sung, &bounds[i], pulse);
            offsets[i] = offset;
            steps.push(Step { word: i, options });
        } else if let Some(peak) = gaps.hear(time.len(), i, start, scores) {
            missing[i] = peak;
        }
    });
    protect(chain, sung, &mut steps);
    let original = time.clone();
    let raw: Vec<_> = text.iter().map(|w| w.start).collect();
    // Settle repeated pickups first. This leaves their old, misplaced
    // attacks available to adjacent words in the joint search.
    let pulses = rhythm::propose(chain, &raw, &original, &bounds, &evidence);
    for step in &mut steps {
        if let Some(&Some(t)) = pulses.get(step.word) {
            step.options[0] = Choice {
                time: t,
                score: 0.,
                probability: 1.,
                previous: 0,
            };
            for choice in &mut step.options[1..] {
                choice.score = f32::NEG_INFINITY;
            }
        }
    }
    ordered(chain, &mut time, &mut steps, &bits, &mut support);
    evidence.sections(&mut time, &support);
    for (i, p) in support.iter_mut().enumerate() {
        if original[i] != time[i] || time[i].is_some_and(|t| t.abs_diff(ms(raw[i] as u32)) > 55) {
            *p = 0.;
        }
    }
    evidence.restore(&mut time, &support);
    evidence.responses(&mut time, &bounds);
    refine_offsets(&mut time, &original, &bounds, &offsets, &support);
    // A repeat is identified against the original letter landmarks,
    // before applying small, word-specific timing adjustments.
    let mut anchors = if missing.is_empty() {
        Vec::new()
    } else {
        time.clone()
    };
    center(&mut time, &original, &bounds, &offsets, &support);
    for (i, t) in evidence.releases(&time, &bounds) {
        if time[i].is_some_and(|x| x.abs_diff(t) > 120) {
            time[i] = Some(t);
        }
    }
    let mut refrains = evidence.refrains(&time, &missing);
    for (&i, &[_, end]) in &refrains {
        if time[i + 1].is_some_and(|old| old.abs_diff(end) > 120) && bounds[i + 1].contains(&end) {
            time[i + 1] = Some(end);
        }
    }
    for (i, t) in evidence.pickups(&time, &bounds, lines) {
        time[i] = Some(t);
    }
    evidence.ending(&mut time, &steps, duration);
    if original != time && !update(sung, chain, lines, &time) {
        reserve_cues(chain, lines, &original, &mut time);
        if original != time && !update(sung, chain, lines, &time) {
            return gaps;
        }
        // Never use a rejected start to recover another word.
        refrains = evidence.refrains(&time, &missing);
        anchors = time;
    }
    if !missing.is_empty() {
        evidence.phrases(lines, &anchors);
        evidence.recover(lines, &anchors, &missing, &refrains);
        calls::restore(sung, chain, lines);
    }
    details(chain, sung, lines);
    gaps
}

// Both models only need the final word spans and the cached letter frames.
fn details(chain: &Chain, sung: &Sung, lines: &mut [LyricLine]) {
    network::cuts::complete(chain, sung, lines);
    network::finish::complete(chain, sung, lines);
}

#[cfg(test)]
mod tests {
    use super::super::{utf16_at, KINDS};
    use super::*;

    // The middle line is weak. Its text must survive both a change to the
    // preceding release and a change to the following word's first attack.
    fn example() -> (Chain, Vec<LyricLine>, Sung, Vec<(u32, u32)>) {
        passage("one faint line")
    }

    fn passage(middle: &str) -> (Chain, Vec<LyricLine>, Sung, Vec<(u32, u32)>) {
        let lyrics = crate::formats::plain(&format!(
            "Café, taking shelter nearby\n{middle}\n𐐀ir, another quiet afternoon"
        ));
        let chain = Chain::of(&lyrics).unwrap();
        let mut lines = lyrics.lines;
        let mut song = Sung {
            letters: vec![[-9.; KINDS]; 702],
            events: vec![[-5.; 2]; 351],
            acoustic: vec![[0; 24]; 351],
            word_features: vec![[0; 192]; 176],
        };
        let mut path = Vec::new();
        for row in &mut song.letters {
            row[0] = -0.02;
        }
        for (i, word) in chain.words.iter().enumerate() {
            let frame = 40 + i * 58;
            let line = &mut lines[word.line];
            let start_ms = ms(frame as u32);
            let end_ms = ms((frame + 47) as u32);
            if i == 0 || chain.words[i - 1].line != word.line {
                line.start_ms = start_ms;
            }
            line.end_ms = end_ms;
            if word.line != 1 {
                line.words.push(LyricWord {
                    start_ms,
                    end_ms,
                    start: utf16_at(&line.text, word.from),
                    end: utf16_at(&line.text, word.to),
                });
            }
            song.events[frame / 2] = [4., 4.];
            for (j, &code) in chain.codes[word.at..word.at + word.len].iter().enumerate() {
                let t = frame + 3 * j;
                song.letters[t][0] = -5.;
                song.letters[t][code as usize] = -0.02;
                path.push((t as u32, t as u32 + 1));
            }
        }
        (chain, lines, song, path)
    }

    #[test]
    fn only_a_complete_supported_line_can_gain_word_times() {
        let (chain, mut lines, song, path) = example();
        let length = ms(song.letters.len() as u32);
        let mut input = alignment(&chain, &lines, length).unwrap();
        let original = input.time.clone();
        let peaks: Vec<_> = original
            .iter()
            .map(|t| Peak {
                time: t.unwrap_or_default(),
                probability: if t.is_some() { 0.98 } else { 0. },
            })
            .collect();
        let places = super::super::places(&chain, &song, &path);
        let evidence = evidence::Evidence::new(&chain, &song, &path, &places);
        lines[2].words.clear();
        input.time[7..].fill(None);
        let before = lines.clone();
        let mut weak = peaks.clone();
        weak[8].probability = 0.1;
        evidence.recover(&mut lines, &input.time, &weak, &Default::default());
        assert_eq!(lines, before);
        let mut conflict = peaks.clone();
        conflict[7].time = lines[1].end_ms - 100;
        evidence.recover(&mut lines, &input.time, &conflict, &Default::default());
        assert_eq!(lines, before);
        evidence.recover(&mut lines, &input.time, &peaks, &Default::default());
        assert_eq!(lines[..2], before[..2]);
        assert_eq!(alignment(&chain, &lines, length).unwrap().time, original);
        // The first character occupies two UTF-16 code units.
        assert_eq!(groups(&lines[2]).next().unwrap().last().unwrap().end, 5);
        assert!(lines[2].words.iter().all(|w| w.start_ms < w.end_ms));
    }

    #[test]
    fn short_pickups_need_a_sustained_voice_between_distinct_attacks() {
        let lyrics =
            crate::formats::plain("morning sunshine\ngo anywhere\ngo anywhere\ngo anywhere");
        let chain = Chain::of(&lyrics).unwrap();
        let mut lines = lyrics.lines;
        for (i, line) in lines.iter_mut().enumerate() {
            line.end_ms = ms(105 + 130 * i as u32);
        }
        let mut song = Sung {
            letters: vec![[-9.; KINDS]; 512],
            events: vec![[-5.; 2]; 256],
            acoustic: vec![[0; 24]; 256],
            word_features: vec![[0; 192]; 128],
        };
        let starts = [20, 80, 150, 210, 280, 340, 410, 470];
        let time = starts.map(|t| Some(ms(t)));
        let places = starts.map(|t| super::super::Place {
            from: t,
            to: t + 10,
            heard: -0.5,
        });
        let bounds = vec![0..ms(512); 8];
        let check = |song: &Sung| {
            let evidence = evidence::Evidence::new(&chain, song, &[], &places);
            evidence.pickups(&time, &bounds, &lines)
        };
        for frame in [126, 256, 386] {
            song.letters[frame][super::super::SPACE as usize] = -0.2;
            let tick = frame / 2;
            song.events[tick..=tick + 12].fill([3., -4.]);
            song.events[tick][1] = 3.;
            song.events[tick + 12][1] = 3.;
        }
        assert_eq!(check(&song), [(2, ms(126)), (4, ms(256)), (6, ms(386))]);
        song.events[130][0] = -5.;
        assert!(check(&song).is_empty(), "a pause separates two voices");
        song.events[128..=140].fill([3., 3.]);
        assert!(check(&song).is_empty(), "one broad attack");
    }

    #[test]
    fn a_changed_call_needs_matching_audio_before_retiming_its_response() {
        let text = crate::formats::plain(&format!(
            "{}Soft blue morning",
            "Clear blue morning\n".repeat(4)
        ));
        let chain = Chain::of(&text).unwrap();
        let mut song = Sung {
            letters: vec![[-9.; KINDS]; 800],
            events: vec![[-5.; 2]; 400],
            acoustic: vec![[0; 24]; 400],
            word_features: vec![[0; 192]; 200],
        };
        let mut seed = 127u32;
        for x in song.word_features[..36].as_flattened_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *x = (seed >> 24) as i8;
        }
        for i in 36..200 {
            song.word_features[i] = song.word_features[i % 36];
        }
        let tick = |t: usize| (t as f32 * TICK).round() as i64;
        let mut original: Vec<_> = (0..15).map(|i| Some(tick(8 + 12 * i))).collect();
        original[13] = Some(tick(171));
        original[14] = Some(tick(183));
        let check = |song: &Sung, bounds: &[Range<i64>]| {
            let places: Vec<_> = (0..15)
                .map(|i| super::super::Place {
                    from: i * 48 + 32,
                    to: i * 48 + 64,
                    heard: -0.5,
                })
                .collect();
            let evidence = evidence::Evidence::new(&chain, song, &[], &places);
            let mut times = original.clone();
            evidence.responses(&mut times, bounds);
            times
        };
        let mut bounds = vec![0..tick(200); 15];
        let adjusted = check(&song, &bounds);
        assert_eq!(adjusted[..13], original[..13]);
        assert!(adjusted[13].unwrap().abs_diff(tick(164)) <= 1);
        assert!(adjusted[14].unwrap().abs_diff(tick(176)) <= 1);
        bounds[14].start = tick(180);
        assert_eq!(check(&song, &bounds), original);
        bounds[14].start = 0;
        song.word_features.fill([0; 192]);
        assert_eq!(check(&song, &bounds), original);
    }

    #[test]
    fn refitting_never_fills_a_weak_line_or_cuts_a_character() {
        let (chain, mut lines, song, _) = example();
        let weak = lines[1].clone();
        let length = ms(song.letters.len() as u32);
        let mut input = alignment(&chain, &lines, length).unwrap();
        assert!(input.bounds[3].end <= weak.end_ms);
        assert!(input.bounds[7].start > weak.start_ms);
        assert!(input.time[4..7].iter().all(Option::is_none));
        input.time[0] = Some(330);
        input.time[3] = Some(weak.start_ms - 24);
        input.time[7] = Some(weak.end_ms);
        assert!(update(&song, &chain, &mut lines, &input.time));
        assert_eq!(lines[0].start_ms, 330);
        assert_eq!(lines[0].end_ms, weak.start_ms);
        assert_eq!(lines[1], weak);
        assert_eq!(lines[2].start_ms, weak.end_ms);
        assert_eq!(groups(&lines[0]).next().unwrap().last().unwrap().end, 5);
        assert_eq!(groups(&lines[2]).next().unwrap().last().unwrap().end, 5);
        assert_eq!(alignment(&chain, &lines, length).unwrap().time, input.time);
        assert!(lines
            .iter()
            .flat_map(|l| &l.words)
            .all(|w| w.start_ms < w.end_ms));
    }

    #[test]
    fn moving_an_attack_keeps_a_note_longer_than_the_letter_search() {
        let (chain, mut lines, mut song, _) = example();
        song.letters.resize(1500, [-9.; KINDS]);
        song.events.resize(750, [-5.; 2]);
        for event in &mut song.events[300..620] {
            event[0] = 5.;
        }
        let last = lines.last_mut().unwrap();
        last.end_ms = ms(1240);
        last.words.last_mut().unwrap().end_ms = last.end_ms;
        let mut starts = alignment(&chain, &lines, ms(1500)).unwrap().time;
        *starts.last_mut().unwrap().as_mut().unwrap() -= 100;
        assert!(update(&song, &chain, &mut lines, &starts));
        let word = lines.last().unwrap().words.last().unwrap();
        assert_eq!(word.end_ms, ms(1240));
    }

    #[test]
    fn a_moved_faint_syllable_stays_visible_without_crossing_the_next_word() {
        for space in [70, 800] {
            let (chain, mut lines, mut sung, path) = passage("I");
            sung.events.fill([-5.; 2]);
            // The previous release now covers the original attack of "I".
            let word = &chain.words[4];
            let at = path[word.at].0 as usize + 10;
            let start = ms(at as u32);
            for (frame, code) in (at..).zip(&chain.codes[word.at..word.at + word.len]) {
                sung.letters[frame][0] = -5.;
                sung.letters[frame][*code as usize] = -0.02;
            }
            lines[0].end_ms = start;
            lines[0].words.last_mut().unwrap().end_ms = start;
            lines[2].start_ms = start + space;
            lines[2].words[0].start_ms = start + space;
            gaps::Alternatives::default().fill(&chain, &sung, &path, &mut lines);
            assert_eq!(lines[1].start_ms, start);
            assert_eq!(lines[1].end_ms, start + space.min(100));
            assert_eq!(lines[2].start_ms, start + space);
        }
    }

    #[test]
    fn only_a_matching_phrase_can_resolve_a_weak_word_from_a_repeat() {
        for (middle, expected) in [("Café other", 68.), ("Café taking", 78.)] {
            let (chain, mut lines, mut song, path) = passage(middle);
            let mut scores = [[-40., 0.]; KEEP];
            scores[68][0] = 1.;
            scores[78][0] = 0.;
            let mut alternatives = gaps::Alternatives::default();
            alternatives.hear(chain.words.len(), 4, 0, &scores);
            // The quieter attack has the same sound as the opening word.
            for t in 0..19 {
                song.word_features[4 + t][t] = 95;
                song.word_features[72 + t][t] = 95;
            }
            let original = lines[0].words.clone();
            alternatives.fill(&chain, &song, &path, &mut lines);
            assert_eq!(lines[0].words, original);
            assert_eq!(lines[1].words[0].start_ms, (expected * TICK).round() as i64);
        }
    }

    #[test]
    fn a_long_release_cannot_consume_the_following_faint_words() {
        for left in [0, 20] {
            check_release_before_gap(left);
        }
    }

    fn check_release_before_gap(left: i64) {
        let (chain, mut lines, sung, path) = example();
        let next = lines[2].start_ms;
        let previous = lines[0].words.last_mut().unwrap();
        let start = previous.start_ms;
        previous.end_ms = next - left;
        lines[0].end_ms = next - left;
        gaps::Alternatives::default().fill(&chain, &sung, &path, &mut lines);
        let previous = lines[0].words.last().unwrap();
        assert_eq!(previous.start_ms, start);
        assert_eq!(previous.end_ms, lines[0].end_ms);
        assert!(previous.end_ms <= next - 3 * 70);
        assert_eq!(groups(&lines[1]).count(), 3);
        assert!(lines[0].end_ms <= lines[1].start_ms);
        assert!(lines[1].end_ms <= lines[2].start_ms);
        assert_eq!(lines[2].start_ms, next);
        for parts in groups(&lines[1]) {
            assert!(parts.last().unwrap().end_ms > parts[0].start_ms);
        }
    }

    #[test]
    fn moving_the_next_word_reveals_a_hold_but_never_fills_a_rest() {
        for continuous in [false, true] {
            let (chain, mut lines, mut sung, _) = example();
            let old = lines[0].words[1].start_ms;
            lines[0].words[0].end_ms = old;
            let at = (old as f64 * RATE / 2000.).round() as usize;
            if continuous {
                for event in &mut sung.events[at..at + 24] {
                    event[0] = 4.;
                }
            } else {
                sung.events[at][0] = -4.;
            }
            let mut starts = alignment(&chain, &lines, ms(sung.letters.len() as u32)).unwrap().time;
            starts[1] = Some(old + 280);
            assert!(update(&sung, &chain, &mut lines, &starts));
            assert_eq!(lines[0].words[0].end_ms, if continuous { old + 280 } else { old });
        }
    }

    #[test]
    fn a_crowded_cue_keeps_independent_corrections() {
        let (chain, mut lines, song, _) = example();
        let length = ms(song.letters.len() as u32);
        let input = alignment(&chain, &lines, length).unwrap();
        let weak = lines[1].clone();
        let mut starts = input.time.clone();
        starts[0] = Some(330);
        starts[3] = Some(weak.end_ms - 100);
        assert!(input.bounds[3].contains(&starts[3].unwrap()));
        assert!(!update(&song, &chain, &mut lines, &starts));
        reserve_cues(&chain, &lines, &input.time, &mut starts);
        assert!(update(&song, &chain, &mut lines, &starts));
        assert_eq!(lines[0].start_ms, 330);
        assert_eq!(lines[1], weak);
        assert_eq!(alignment(&chain, &lines, length).unwrap().time[3], input.time[3]);
    }

    #[test]
    fn two_estimated_lines_keep_their_order_after_a_late_boundary() {
        let lyrics = crate::formats::plain(
            "winter sunlight\nfirst quiet line\nsecond quiet line\nsummer sunlight",
        );
        let chain = Chain::of(&lyrics).unwrap();
        let mut lines = lyrics.lines;
        for (i, line) in lines.iter_mut().enumerate() {
            line.start_ms = 1000 * i as i64;
            line.end_ms = line.start_ms + 900;
        }
        let mut starts = vec![None; chain.words.len()];
        starts[0] = Some(0);
        starts[1] = Some(1580);
        starts[8] = Some(3100);
        starts[9] = Some(3600);
        for i in [0, 3] {
            let line = &mut lines[i];
            line.words.push(LyricWord {
                start_ms: line.start_ms,
                end_ms: line.end_ms,
                start: 0,
                end: 6,
            });
        }
        let before = lines.clone();
        let mut limits = vec![4000; starts.len()];
        assert!(accommodate(&chain, &mut lines, &starts, &mut limits, 4000));
        assert_eq!(lines[0], before[0]);
        assert_eq!(lines[3], before[3]);
        assert!(lines[1].words.is_empty() && lines[2].words.is_empty());
        assert_eq!(limits[1], lines[1].start_ms);
        assert!(1580 < limits[1] && lines[2].end_ms <= 3100);
        assert!(lines[1].end_ms < lines[2].start_ms);
        assert!(lines[1].start_ms < lines[1].end_ms && lines[2].start_ms < lines[2].end_ms);

        starts[8] = Some(1600);
        let mut lines = before.clone();
        assert!(!accommodate(&chain, &mut lines, &starts, &mut limits, 4000));
        assert_eq!(lines, before);
    }

    #[test]
    fn full_pass_accepts_an_odd_event_count_and_preserves_accepted_words() {
        let (chain, mut lines, mut song, path) = example();
        let before = lines.clone();
        let length = ms(song.letters.len() as u32);
        refine(&chain, &song, &path, &mut lines);
        let actual = alignment(&chain, &lines, length).unwrap();
        assert_eq!(actual.time.iter().flatten().count(), 8);
        assert_eq!(lines[1], before[1]);
        assert!(lines[0].end_ms <= lines[1].start_ms && lines[1].end_ms <= lines[2].start_ms);
        song.word_features.pop();
        let mut unchanged = before.clone();
        refine(&chain, &song, &path, &mut unchanged);
        assert_eq!(unchanged, before);
        unchanged[0].words[1].start_ms = unchanged[0].start_ms;
        assert!(alignment(&chain, &unchanged, length).is_none());
    }

    #[test]
    fn a_peak_cannot_overwrite_a_distant_repair_or_jump_past_a_cue() {
        let (_, _, song, _) = example();
        let mut scores = [[-20., 0.]; KEEP];
        scores[48][0] = 4.;
        let start = ms(80);
        let valid = |bounds, raw| {
            candidates(0, &scores, start, raw, &song, &bounds, None)
                .0
                .into_iter()
                .filter(|c| c.score.is_finite())
                .map(|c| c.time)
                .collect::<Vec<_>>()
        };
        assert_eq!(valid(0..6000, 80), vec![start, ms(192)]);
        assert_eq!(valid(0..ms(192), 80), vec![start]);
        assert_eq!(valid(0..6000, 120), vec![start]);
    }

    #[test]
    fn only_an_independently_spaced_call_can_cross_a_long_rest() {
        let lyrics = crate::formats::plain(
            "sing\nsing\nsing\nplay along with the band until the early morning",
        );
        let chain = Chain::of(&lyrics).unwrap();
        let step = |word, time| Step {
            word,
            options: [Choice {
                time,
                probability: 0.91,
                score: 0.,
                previous: 0,
            }; CHOICES],
        };
        let history = [step(0, 1000), step(1, 6500)];
        let pulse = rhythm::continuation(&chain, &history, 2, 7400, 16600);
        assert!(pulse.as_ref().unwrap().contains(&12000));
        assert!(rhythm::continuation(&chain, &history, 2, 7400, 12200).is_none());
        let mut song = Sung {
            letters: vec![[-12.; 29]; 1500],
            events: vec![[-2.; 2]; 750],
            acoustic: vec![],
            word_features: vec![],
        };
        let mut scores = [[-20., 0.]; KEEP];
        scores[158][0] = 3.;
        scores[59][0] = 2.;
        let choose = |song: &Sung, pulse| {
            candidates(100, &scores, 7400, 637, song, &(0..18000), pulse).0[1].score
        };
        assert!(!choose(&song, pulse.clone()).is_finite());
        song.letters[1032][super::super::SPACE as usize] = -0.5;
        assert!(!choose(&song, None).is_finite());
        assert!(choose(&song, pulse).is_finite());
    }

    #[test]
    fn only_a_dominant_nearby_peak_can_displace_an_unsupported_repair() {
        let (_, _, song, _) = example();
        let start = ms(80);
        let nearby = |scores: &[[f32; 2]; KEEP]| {
            candidates(0, scores, start, 120, &song, &(0..6000), None)
                .0
                .into_iter()
                .filter(|c| c.score.is_finite())
                .map(|c| c.time)
                .collect::<Vec<_>>()
        };
        let mut scores = [[-20., 0.]; KEEP];
        scores[36][0] = 4.;
        assert_eq!(nearby(&scores), vec![start, ms(144)]);
        scores[30][0] = 4.;
        assert_eq!(nearby(&scores), vec![start]);
        scores[30][0] = -20.;
        scores[20][0] = 2.;
        assert_eq!(nearby(&scores), vec![start]);
    }

    #[test]
    fn small_corrections_use_the_recordings_lag_and_preserve_strong_attacks() {
        let mut original: Vec<_> = (1..=24).map(|i| Some(i * 100)).collect();
        original[19] = None;
        let mut bounds = vec![0..2500; 24];
        bounds[22].end = 2310;
        let mut offsets = vec![Some(-30.); 24];
        offsets[15] = Some(10.);
        offsets[16] = Some(60.);
        offsets[17] = Some(-110.);
        offsets[18] = Some(-110.);
        offsets[19] = None;
        offsets[20] = Some(60.);
        offsets[21] = Some(60.);
        offsets[22] = Some(60.);
        let mut time = original.clone();
        let mut support = vec![0.9; 24];
        support[17] = 0.1;
        // No timing estimate for very short or weakly anchored lyrics.
        refine_offsets(
            &mut time[..15],
            &original[..15],
            &bounds[..15],
            &offsets[..15],
            &support[..15],
        );
        assert_eq!(time, original);
        time[20] = Some(2090);
        refine_offsets(&mut time, &original, &bounds, &offsets, &support);
        assert_eq!(time[..16], original[..16]);
        assert_eq!(
            time[16..],
            [
                Some(1740),
                Some(1776),
                Some(1900),
                None,
                Some(2090),
                Some(2240),
                Some(2300),
                Some(2400)
            ]
        );
    }

    #[test]
    fn a_repaired_word_or_distant_peak_cannot_set_the_recordings_lag() {
        let (_, _, sung, _) = example();
        let mut scores = [[-20., 0.]; KEEP];
        scores[20][0] = 4.;
        let offset = |raw, scores: &[[f32; 2]; KEEP]| {
            candidates(0, scores, ms(80), raw, &sung, &(0..6000), None).1
        };
        assert!(offset(80, &scores).is_some());
        assert_eq!(offset(120, &scores), None);
        scores[40][0] = 4.;
        assert_eq!(offset(80, &scores), None);
    }

    #[test]
    fn before_a_long_gap_only_refine_a_clear_attack_within_one_tick() {
        let start = |support, offset, old, next| {
            let mut starts = [Some(200), Some(500), next];
            center(
                &mut starts,
                &[Some(200), old, next],
                &[0..500, 300..1200, 1200..3000],
                &[None, Some(offset), None],
                &[0., support, 0.],
            );
            starts[1]
        };

        assert_eq!(start(0.98, -35., Some(500), Some(2000)), Some(468));
        assert_eq!(start(0.89, -35., Some(500), Some(2000)), Some(500));
        assert_eq!(start(0.98, 60., Some(500), Some(2000)), Some(500));
        assert_eq!(start(0.98, -35., Some(450), Some(2000)), Some(500));
        assert_eq!(start(0.98, -35., Some(500), None), Some(500));
    }

    #[test]
    fn only_a_clear_interior_peak_can_refine_an_unmoved_start() {
        let mut starts = vec![
            Some(90),
            Some(190),
            Some(290),
            Some(410),
            Some(510),
            None,
            Some(800),
            Some(900),
            Some(2100),
            Some(2300),
            Some(2500),
        ];
        let old = starts.clone();
        let mut bounds = vec![0..3000; starts.len()];
        bounds[3].end = 430;
        let mut strength = vec![0.9; starts.len()];
        strength[2] = 0.1;
        let mut offsets = vec![Some(60.); starts.len()];
        offsets[1] = Some(-60.);
        offsets[9] = Some(-120.);
        starts[8] = Some(2090);
        center(&mut starts, &old, &bounds, &offsets, &strength);
        assert_eq!(
            starts,
            [
                Some(130),
                Some(166),
                Some(290),
                Some(410),
                Some(510),
                None,
                Some(800),
                Some(900),
                Some(2090),
                Some(2300),
                Some(2500)
            ]
        );
    }

    #[test]
    fn a_second_attack_in_a_pause_needs_room_and_a_contiguous_transcript() {
        let (chain, _, mut song, _) = example();
        let select = |song: &Sung, following, word, probability| {
            let at = |word, frame| {
                let mut options = [Choice {
                    time: ms(frame),
                    score: f32::NEG_INFINITY,
                    probability: 0.,
                    previous: 0,
                }; CHOICES];
                options[0].score = 0.;
                options[0].probability = 1.;
                Step { word, options }
            };
            let mut steps = vec![at(0, 40), at(1, 98), at(word, following)];
            steps[1].options[1] = Choice {
                time: ms(156),
                score: -0.7,
                probability,
                previous: 0,
            };
            protect(&chain, song, &mut steps);
            let mut time = [Some(ms(40)), Some(ms(98)), None, None];
            time[word] = Some(ms(following));
            ordered(&chain, &mut time, &mut steps, &context(&chain), &mut [0.; 4]);
            time[1]
        };
        assert_eq!(select(&song, 214, 2, 0.8), Some(ms(156)));
        assert_eq!(select(&song, 185, 2, 0.8), Some(ms(98)));
        assert_eq!(select(&song, 214, 3, 0.8), Some(ms(98)));
        assert_eq!(select(&song, 214, 2, 0.4), Some(ms(98)));
        song.events[78] = [-4.; 2];
        assert_eq!(select(&song, 214, 2, 0.8), Some(ms(98)));
    }

    #[test]
    fn a_run_can_share_the_cost_of_a_shift_only_on_consecutive_attacks() {
        let (chain, _, _, _) = example();
        let solve = |last, attack, strength| {
            let mut steps = Vec::new();
            let mut starts = [None; 4];
            for (word, here, earlier) in [(0, 600, 400), (1, 800, 600), (last, 1000, attack)] {
                let mut options = [Choice {
                    time: here,
                    score: f32::NEG_INFINITY,
                    probability: 0.,
                    previous: 0,
                }; CHOICES];
                starts[word] = Some(here);
                options[0].probability = if word == 0 { 0.9 } else { 0.05 };
                options[0].score = options[0].probability.ln();
                options[1] = Choice {
                    time: earlier,
                    score: if word == 0 { -5. } else { -1.4 },
                    probability: if word == 0 {
                        0.02
                    } else if word == 1 {
                        0.9
                    } else {
                        strength
                    },
                    previous: 0,
                };
                steps.push(Step { word, options });
            }
            ordered(&chain, &mut starts, &mut steps, &context(&chain), &mut [0.; 4]);
            starts
        };
        assert_eq!(solve(2, 800, 0.9), [Some(400), Some(600), Some(800), None]);
        assert_eq!(solve(3, 800, 0.9), [Some(600), Some(800), None, Some(1000)]);
        assert_eq!(solve(2, 800, 0.4)[0], Some(600));
        assert_eq!(solve(2, 700, 0.9)[0], Some(600));
    }

    #[test]
    fn neighboring_words_cannot_win_the_same_beat() {
        let (chain, _, _, _) = example();
        let mut time = vec![Some(400), Some(800), Some(1200)];
        let mut steps = Vec::new();
        for (word, &start) in time.iter().enumerate() {
            let mut options = [Choice {
                time: start.unwrap(),
                score: f32::NEG_INFINITY,
                probability: 0.,
                previous: 0,
            }; CHOICES];
            options[0].score = 0.;
            options[1].time = 810;
            options[1].score = if word == 1 { 3. } else { 1. };
            steps.push(Step { word, options });
        }
        ordered(&chain, &mut time, &mut steps, &context(&chain), &mut [0.; 3]);
        assert_eq!(time, [Some(400), Some(810), Some(1200)]);
    }

    #[test]
    fn crossing_a_rest_needs_two_agreeing_peaks_and_no_missing_word() {
        let (chain, _, _, _) = example();
        let solve = |right: usize, probability: f32| {
            let mut steps = Vec::new();
            let mut times = [None; 3];
            for (word, first, stay, second, score, mass) in [
                (0, 400, 0.08f32, 4350, -2.95, 0.60),
                (right, 4400, 0.02, 4650, -1.30, probability),
            ] {
                times[word] = Some(first);
                let mut options = [Choice {
                    time: first,
                    score: f32::NEG_INFINITY,
                    probability: 0.,
                    previous: 0,
                }; CHOICES];
                options[0].score = stay.ln();
                options[0].probability = stay;
                options[1] = Choice {
                    time: second,
                    score,
                    probability: mass,
                    previous: 0,
                };
                steps.push(Step { word, options });
            }
            ordered(&chain, &mut times, &mut steps, &context(&chain), &mut [0.; 3]);
            times
        };
        assert_eq!(solve(1, 0.8), [Some(4350), Some(4650), None]);
        assert_eq!(solve(1, 0.4), [Some(400), Some(4650), None]);
        assert_eq!(solve(2, 0.8), [Some(400), None, Some(4650)]);
    }
}
