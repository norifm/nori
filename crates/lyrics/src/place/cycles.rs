//! A repeated lyric can slip a beat while every word still lands on a note.
//! Estimate the period from the recording and the spacing within it from
//! other performances. Leave independently timed lines and words alone.

mod copies;
mod gaps;
mod meter;

use super::{
    acoustic, evidence, places, reflow, returns, supported_line, Chain, Place, Sung, Word, SPACE,
};
use std::collections::HashMap;
use std::ops::Range;

// Bound the search even for a whole song written as one repeating chant.
const MAX_WORDS: usize = 72;
const MAX_PHRASE: usize = 16;
const MIN_WORDS: usize = 12;

struct Repetitions<'a> {
    chain: &'a Chain,
    sung: &'a Sung,
    original: &'a [Place],
    least: f32,
}

#[derive(PartialEq)]
enum Form {
    Phrase,
    Chant,
    Spaced,
}

struct Run {
    words: Range<usize>,
    width: usize,
    form: Form,
}

struct Schedule {
    starts: Vec<u32>,
    support: f32,
    votes: usize,
}

pub(super) struct Revision {
    pub(super) path: Vec<(u32, u32)>,
    pub(super) places: Vec<Place>,
}

impl Repetitions<'_> {
    fn same(&self, a: &Word, b: &Word) -> bool {
        a.len == b.len
            && a.len <= 20
            && self.chain.codes[a.at..a.at + a.len] == self.chain.codes[b.at..b.at + b.len]
    }

    fn repeated(&self, first: usize, width: usize) -> Option<Run> {
        let words = &self.chain.words;
        let phrase = &words[first..first + width];
        let begins = |w: &Word| self.chain.lines[w.at];
        let chant = phrase.iter().all(|w| self.same(w, &phrase[0]));
        if chant {
            // The text alone cannot tell us how to group identical calls.
            if !begins(&phrase[0])
                || phrase[1..].iter().any(begins)
                || !begins(&words[first + width])
            {
                return None;
            }
        } else if first > 0 && self.same(&words[first - 1], &phrase[width - 1]) {
            return None;
        }
        let mut len = width;
        while len < MAX_WORDS
            && first + len < words.len()
            && self.same(&words[first + len], &phrase[len % width])
            && (!chant || begins(&words[first + len]) == len.is_multiple_of(width))
        {
            len += 1;
        }
        let copies = len / width;
        if copies < 3 || copies * width < MIN_WORDS {
            return None;
        }
        // A pickup can be the last few words of the same phrase. Prefer
        // complete repetitions starting at the printed line boundaries.
        let start = (first..=first + len % width).max_by_key(|&at| {
            let lines = (0..copies)
                .filter(|k| begins(&words[at + k * width]))
                .count();
            (lines, std::cmp::Reverse(at))
        })?;
        Some(Run {
            words: start..start + copies * width,
            width,
            form: if chant { Form::Chant } else { Form::Phrase },
        })
    }

    // Every pair of corresponding starts votes for a period. Check only
    // the leading clusters in the local features, sampled at half rate.
    fn period(&self, run: &Run) -> Option<(u32, f32)> {
        let ps = &self.original[run.words.clone()];
        let span = ps.last()?.from - ps[0].from;
        let estimate = span as usize * run.width / (ps.len() - 1);
        if !(24..=1400).contains(&estimate) {
            return None;
        }
        let low = (estimate * 3 / 5).max(10 * run.width) / 2;
        let high = (estimate * 8 / 5).min(1600) / 2;
        if low >= high {
            return None;
        }
        let mut votes = vec![0u32; high - low + 1];
        let mut total = 0;
        for shift in (run.width..ps.len()).step_by(run.width) {
            let cycles = (shift / run.width) as u32;
            for (p, q) in ps.iter().zip(&ps[shift..]) {
                let elapsed = q.from - p.from;
                let lo = (elapsed.saturating_sub(12) / (2 * cycles)) as usize;
                let hi = ((elapsed + 12) / (2 * cycles)) as usize;
                for d in lo.max(low)..=hi.min(high) {
                    votes[d - low] += 12u32.saturating_sub(elapsed.abs_diff(2 * cycles * d as u32));
                }
                total += 12;
            }
        }
        let mut best = None;
        let mut score = 0.;
        let first = ps[0].from as usize / 2;
        let len = span as usize / 2;
        let patch =
            |start: usize| acoustic::patch(&self.sung.acoustic[start..start + acoustic::FRAMES]);
        for _ in 0..8 {
            let (index, &vote) = votes.iter().enumerate().max_by_key(|(_, v)| *v)?;
            if vote * 20 < total {
                break;
            }
            let start = index.saturating_sub(3);
            let end = (index + 4).min(votes.len());
            for (k, v) in votes[start..end].iter_mut().enumerate() {
                let d = start + k + low;
                let timing = std::mem::take(v) as f32 / total as f32;
                if timing < 0.045 || d + acoustic::FRAMES >= len {
                    continue;
                }
                let range = len - d - acoustic::FRAMES;
                let n = ((len - d) / acoustic::FRAMES).clamp(1, 16);
                let mut sound = 0.;
                for j in 0..n {
                    let at = first + j * range / (n - 1).max(1);
                    sound += acoustic::similarity(&patch(at), &patch(at + d));
                }
                sound /= n as f32;
                let quality = sound + 0.36 * timing;
                if quality > score {
                    best = Some(((2 * d) as u32, sound));
                    score = quality;
                }
            }
        }
        best
    }

    fn strength(&self, t: u32, word: &Word) -> f32 {
        let k = t as usize;
        let sung = self.sung;
        let range = &sung.letters[k.saturating_sub(2)..(k + 3).min(sung.letters.len())];
        let sep = range
            .iter()
            .map(|r| r[SPACE as usize])
            .fold(f32::NEG_INFINITY, f32::max);
        let opening = self.chain.codes[word.at + 1] as usize;
        let letter = sung.letters[k.saturating_sub(1)..(k + 10).min(sung.letters.len())]
            .iter()
            .map(|r| r[opening])
            .fold(f32::NEG_INFINITY, f32::max);
        let events = &sung.events[(k / 2).saturating_sub(1)..(k / 2 + 2).min(sung.events.len())];
        let event = |j: usize| {
            let x = events
                .iter()
                .map(|e| e[j])
                .fold(f32::NEG_INFINITY, f32::max);
            1. / (1. + (-x).exp())
        };
        sep.exp() + event(1) + 0.3 * event(0) + 1.5 * (0.45 * letter).exp()
    }

    // Use one complete performance for the pattern inside each cycle.
    // Mixing independent medians could put two starts on the same note.
    fn schedule(&self, run: &Run, duration: u32, budget: &mut usize) -> Option<Schedule> {
        let words = &self.chain.words;
        let copies = &words[run.words.clone()];
        let ps = &self.original[run.words.clone()];
        let (width, n) = (run.width, ps.len());
        let lower = run
            .words
            .start
            .checked_sub(1)
            .map_or(0, |j| self.original[j].from + 6);
        let upper = self.limit(run.words.end);
        let mut chosen = None;
        let mut top = 0.;
        let sources = words.windows(width).enumerate().filter(|(_, phrase)| {
            phrase.iter().zip(copies).all(|(a, b)| self.same(a, b))
                && (run.form != Form::Chant
                    || (self.chain.lines[phrase[0].at]
                        && self.chain.lines[phrase[width - 1].at + phrase[width - 1].len]))
        });
        for (start, _) in sources.take(24) {
            let exemplar = &self.original[start..start + width];
            let mut relative = [0; MAX_WORDS];
            for (j, t) in relative[..n].iter_mut().enumerate() {
                *t = exemplar[j % width].from - exemplar[0].from + duration * (j / width) as u32;
            }
            let relative = &relative[..n];
            if relative[width - 1] >= duration || upper <= relative[n - 1] + 6 {
                continue;
            }
            // Allow a rest at the end. Reject collapsed words and long
            // instrumental gaps inside a supposed example.
            if relative[..=width].windows(2).any(|p| p[1] - p[0] < 9)
                || relative[..width]
                    .windows(2)
                    .any(|p| (p[1] - p[0]) * 5 > duration * 2)
                || relative[width - 1] * 5 < duration * 2
            {
                continue;
            }
            let mut origins = [0u32; MAX_WORDS];
            for (out, (p, &r)) in origins.iter_mut().zip(ps.iter().zip(relative)) {
                *out = p.from.saturating_sub(r);
            }
            let origins = &mut origins[..n];
            origins.sort_unstable();
            let mut previous = None;
            for &at in origins.iter() {
                if at.abs_diff(origins[n / 2]) > duration || previous.is_some_and(|p| at <= p + 2) {
                    continue;
                }
                previous = Some(at);
                if origins.iter().filter(|&&p| p.abs_diff(at) <= 11).count() < 3 {
                    continue;
                }
                for origin in
                    at.saturating_sub(4).max(lower)..=(at + 4).min(upper - relative[n - 1] - 6)
                {
                    *budget = budget.checked_sub(n)?;
                    let mut sum = 0.;
                    let mut quality = 0.;
                    let mut per = [0.; MAX_PHRASE];
                    let mut votes = 0;
                    for (j, word) in copies.iter().enumerate() {
                        let t = origin + relative[j];
                        let drift = t.abs_diff(ps[j].from);
                        votes += usize::from(drift <= 8);
                        let support = self.strength(t, word);
                        let letter = ps[j].heard / (word.len - 1) as f32;
                        let hint = (1.25 + 0.3 * (letter + 3.5).clamp(-1., 1.))
                            * (-(drift as f32).powi(2) / 60.).exp();
                        sum += support;
                        per[j % width] += support + hint;
                        quality += support + hint - 0.04 * (drift as f32 / 24.).ln_1p();
                    }
                    // Every position in the phrase should be audible.
                    let worst = per[..width].iter().copied().fold(f32::INFINITY, f32::min);
                    quality = (quality + 0.26 * worst * width as f32) / n as f32;
                    if quality > top {
                        top = quality;
                        chosen = Some(Schedule {
                            starts: relative.iter().map(|r| origin + r).collect(),
                            support: sum / n as f32,
                            votes,
                        });
                    }
                }
            }
        }
        chosen
    }

    // A block can be regular even when the singer changes the phrasing.
    // Keep an already well-supported passage if moving it costs most of a
    // word attack. A badly stretched word can make the old average misleading.
    fn supported(&self, run: &Run, times: &[u32]) -> bool {
        let mut moves = 0;
        let (mut original, mut proposed) = (0., 0.);
        let (mut best, mut worst) = (f32::NEG_INFINITY, f32::INFINITY);
        for (i, &t) in run.words.clone().zip(times) {
            let p = &self.original[i];
            if p.from == t {
                continue;
            }
            let w = &self.chain.words[i];
            let heard = p.heard / (w.len - 1) as f32;
            best = best.max(heard);
            worst = worst.min(heard);
            original += self.strength(p.from, w);
            proposed += self.strength(t, w);
            moves += 1;
        }
        moves >= 2
            && original.max(proposed) >= moves as f32
            && (best < self.least
                || worst < self.least - 1.5
                || original - proposed <= 0.55 * moves as f32)
    }

    fn limit(&self, end: usize) -> u32 {
        self.original
            .get(end)
            .map_or(self.sung.letters.len() as u32, |p| p.from)
    }

    // A silent introduction can look periodic too. Require the first and
    // last copies to be stronger than extending the pattern either way.
    fn edges(&self, run: &Run, duration: u32, times: &[u32], minimum: f32) -> bool {
        let strength = |times: &[u32], delta: i64| {
            times
                .iter()
                .zip(&self.chain.words[run.words.start..])
                .map(|(&at, w)| {
                    let t = i64::from(at) + delta;
                    if t >= 0 && t < self.sung.letters.len() as i64 {
                        self.strength(t as u32, w)
                    } else {
                        0.
                    }
                })
                .sum::<f32>()
                / run.width as f32
        };
        let duration = i64::from(duration);
        [
            (&times[..run.width], -duration),
            (&times[times.len() - run.width..], duration),
        ]
        .into_iter()
        .all(|(edge, offset)| {
            let here = strength(edge, 0);
            here >= minimum && here >= strength(edge, offset) + 0.4
        })
    }

    // A block with no accepted words needs two other, separately heard
    // performances of the phrase with the same internal spacing.
    fn matches(&self, run: &Run, times: &[u32]) -> bool {
        let words = &self.chain.words;
        let mut next = 0;
        let mut count = 0;
        for (k, phrase) in words.windows(run.width).enumerate() {
            if k < next || k < run.words.end && k + run.width > run.words.start {
                continue;
            }
            let ps = &self.original[k..k + run.width];
            if phrase
                .iter()
                .zip(&words[run.words.start..])
                .all(|(a, b)| self.same(a, b))
                && evidence(phrase, ps) >= self.least
                && (1..run.width)
                    .all(|j| (ps[j].from - ps[0].from).abs_diff(times[j] - times[0]) <= 6)
            {
                count += 1;
                if count == 2 {
                    return true;
                }
                next = k + run.width;
            }
        }
        false
    }

    fn lines(
        &self,
        run: &Run,
        repairs: &HashMap<usize, Vec<Place>>,
    ) -> Option<(usize, Vec<Range<usize>>)> {
        let words = &self.chain.words;
        let mut lines = Vec::new();
        let mut clear = 0;
        let mut left = words.partition_point(|w| w.line < words[run.words.start].line);
        while left < run.words.end {
            if repairs.contains_key(&left) {
                return None;
            }
            let right = left
                + words[left..]
                    .iter()
                    .take_while(|w| w.line == words[left].line)
                    .count();
            let (line, ps) = (&words[left..right], &self.original[left..right]);
            let score = evidence(line, ps);
            if score >= self.least || supported_line(self.sung, line, ps, score, self.least) {
                clear += 1;
            }
            lines.push(left..right);
            left = right;
        }
        Some((clear, lines))
    }
}

// A different verse can have the same tempo but a different phrasing.
// Reject it when a majority here agrees on a conflicting start.
fn conflicts(old: &[Place], times: &[u32], width: usize) -> bool {
    (0..width).any(|k| {
        let errors = (k..old.len())
            .step_by(width)
            .map(|p| i64::from(old[p].from) - i64::from(times[p]));
        errors.clone().all(|x| x.abs() > 8)
            && errors.clone().any(|x| {
                x.abs() > 12
                    && errors.clone().filter(|y| x.abs_diff(*y) <= 6).count() * 2
                        > old.len() / width
            })
    })
}

struct Correction {
    first: usize,
    duration: u32,
    times: Vec<u32>,
    // Line ranges whose marks the renderer takes from the repair table.
    admitted: Vec<Range<usize>>,
}

struct Budget {
    patterns: usize,
    meter: usize,
}

impl Repetitions<'_> {
    fn agrees_with_repair(&self, run: &Run, times: &[u32], left: usize, line: &[Place]) -> bool {
        let offset = left - run.words.start;
        let matches = |at: usize| {
            line.iter()
                .zip(&times[at..at + line.len()])
                .all(|(p, t)| p.from.abs_diff(*t) <= 7)
        };
        if matches(offset) {
            return true;
        }
        let right = left + line.len();
        let raw = &self.original[left..right];
        let words = &self.chain.words[left..right];
        let retimed = line.iter().zip(raw).any(|(p, r)| p.from != r.from);
        if !retimed {
            return evidence(words, raw) < self.least;
        }
        // A weak line can borrow the preceding copy. Accept the new
        // schedule only if it preserves every recovered attack in that
        // identical, complete phrase.
        if run.form == Form::Phrase {
            return run.width >= 3
                && line.len() == run.width
                && offset >= run.width
                && offset.is_multiple_of(run.width)
                && matches(offset - run.width)
                && evidence(words, raw) < self.least;
        }
        run.form == Form::Chant
            && words
                .iter()
                .zip(line)
                .zip(&times[offset..])
                .map(|((word, p), &t)| self.strength(t, word) - self.strength(p.from, word))
                .sum::<f32>()
                >= 0.15 * line.len() as f32
    }

    fn preserve(
        &self,
        run: &Run,
        times: Vec<u32>,
        duration: u32,
        repairs: &HashMap<usize, Vec<Place>>,
    ) -> Option<Correction> {
        let first = run.words.start;
        // The new timing must account for each previously admitted
        // line in full, including its independently recovered attacks.
        let mut admitted = Vec::new();
        for (&left, line) in repairs {
            let right = left + line.len();
            if left < run.words.end && right > first {
                if left < first
                    || right > run.words.end
                    || !self.agrees_with_repair(run, &times, left, line)
                {
                    return None;
                }
                admitted.push(left..right);
            }
        }
        Some(Correction {
            first,
            duration,
            times,
            admitted,
        })
    }

    fn choose(
        &self,
        run: &Run,
        found: &[(u32, u32)],
        repairs: &HashMap<usize, Vec<Place>>,
        budget: &mut Budget,
    ) -> Option<Correction> {
        if run.form == Form::Spaced {
            // These are complete printed lines. Require every one to have
            // passed its own admission test before looking for a lost call.
            for left in run.words.clone().step_by(run.width) {
                let line = left..left + run.width;
                if !repairs.contains_key(&left)
                    && evidence(&self.chain.words[line.clone()], &self.original[line]) < self.least
                {
                    return None;
                }
            }
            let (times, duration) = self.spaced(run, found)?;
            return self.preserve(run, times, duration, repairs);
        }
        let (duration, sound) = self.period(run)?;
        if sound < 0.12 {
            return None;
        }

        // An entire response can land one repetition early or late.
        // Leave the original admission decision in place.
        if sound >= 0.26 {
            if let Some((candidate, times)) = self.metered(run, found, duration, &mut budget.meter)
            {
                if self
                    .lines(&candidate, repairs)
                    .is_some_and(|(clear, _)| clear > 0)
                {
                    return Some(Correction {
                        first: candidate.words.start,
                        duration,
                        times,
                        admitted: Vec::new(),
                    });
                }
            }
        }

        let first = run.words.start;
        let old = &self.original[run.words.clone()];
        let coverage = self.lines(run, repairs);
        let alternate = if run.form == Form::Chant && sound >= 0.26 {
            self.chant(run, duration, &mut budget.patterns)
        } else if matches!(coverage, Some((0, _))) {
            // Completely missing runs have stronger admission checks below.
            None
        } else {
            self.other_copies(run, duration, &mut budget.patterns)
        };
        let lower = first.checked_sub(1).map_or(0, |i| self.original[i].to);
        if let Some((times, duration)) = alternate {
            if times[0] < lower {
                return None;
            }
            return self.preserve(run, times, duration, repairs);
        }

        let (clear, lines) = coverage?;
        let schedule = self.schedule(run, duration, &mut budget.patterns)?;
        let mut times = schedule.starts;
        let (width, n) = (run.width, old.len());
        let mut admitted = Vec::new();
        if clear == 0 {
            if run.form == Form::Chant
                || n / width < 6
                || schedule.support < 1.35
                || !lines
                    .iter()
                    .all(|r| r.start >= first && r.end <= run.words.end && r.len() == width)
                || !self.edges(run, duration, &times, 1.5)
                || !self.matches(run, &times)
            {
                return None;
            }
            admitted = lines;
        } else {
            if sound < 0.24
                || schedule.support < 1.32
                || schedule.votes * 3 < n
                || n == 3 * width && schedule.votes < 2 * width
                || clear != lines.len() && !reflow::unstructured(self.chain)
                || conflicts(old, &times, width)
            {
                return None;
            }
            for (p, t) in old.iter().zip(&mut times) {
                if p.from.abs_diff(*t) <= 10 {
                    *t = p.from;
                }
            }
            if !self.supported(run, &times) {
                return None;
            }
        }
        (times[0] >= lower).then_some(Correction {
            first,
            duration,
            times,
            admitted,
        })
    }
}

pub(super) fn refine(
    chain: &Chain,
    sung: &Sung,
    found: &[(u32, u32)],
    original: &[Place],
    least: f32,
    repairs: &mut HashMap<usize, Vec<Place>>,
) -> Option<Revision> {
    if sung.acoustic.is_empty()
        || sung.acoustic.len() != sung.events.len()
        || sung.events.len() * 2 != sung.letters.len()
    {
        return None;
    }
    let source = Repetitions {
        chain,
        sung,
        original,
        least,
    };
    let mut path = None;
    let mut recovered = Vec::new();
    let mut skipped = 0;
    let mut attempts = 0;
    let mut budget = Budget {
        patterns: 240_000,
        meter: 300_000,
    };
    'search: for first in 0..original.len().saturating_sub(3) {
        if first < skipped {
            continue;
        }
        let widths = 2..=MAX_PHRASE.min((original.len() - first) / 3);
        let adjacent = widths.filter_map(|width| source.repeated(first, width));
        for run in source.calls(first).into_iter().chain(adjacent) {
            attempts += 1;
            if attempts > 12 || budget.patterns < MIN_WORDS {
                break 'search;
            }
            let Some(Correction {
                first: start,
                duration,
                times,
                admitted,
            }) = source.choose(&run, found, repairs, &mut budget)
            else {
                continue;
            };
            let n = times.len();
            let end = start + n;
            let limit = source.limit(end).min(times[n - 1] + duration.min(172));
            if times.windows(2).any(|p| p[1] < p[0] + 3)
                || repairs.iter().any(|(&left, r)| {
                    left + r.len() == start && r.last().is_some_and(|p| p.to > times[0])
                        || left == end && r.first().is_some_and(|p| p.from < limit)
                })
            {
                continue;
            }
            // Refit letters within the new boundaries for syllable timing.
            // A word that cannot fit aborts this whole run.
            let revised = path.get_or_insert_with(|| found.to_vec());
            if !returns::place_at(chain, sung, revised, start, &times, limit, 0) {
                continue;
            }
            recovered.extend(admitted);
            skipped = end;
            break;
        }
    }
    if skipped == 0 {
        return None;
    }
    let path = path?;
    let places = places(chain, sung, &path);
    for range in recovered {
        repairs.insert(range.start, places[range].to_vec());
    }
    Some(Revision { places, path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::{BLANK, KINDS};

    // Two performances outside the chant supply independent examples.
    // The local features repeat every 70 event frames. The letters have
    // different durations and leave a rest at the end of each cycle.
    fn example() -> (Chain, Sung, Vec<(u32, u32)>, Vec<Place>) {
        let phrase = "white birds sing";
        let mut lines = vec![phrase, "again"];
        lines.extend([phrase; 6]);
        lines.extend(["after", phrase]);
        let chain = Chain::of(&crate::formats::plain(&lines.join("\n"))).unwrap();
        let mut sung = Sung {
            letters: vec![[-9.; KINDS]; 1600],
            events: vec![[-5.; 2]; 800],
            acoustic: (0..800)
                .map(|t| std::array::from_fn(|k| ((t % 70 * 251 + k * 7) % 119) as i8))
                .collect(),
            ..Default::default()
        };
        for row in &mut sung.letters {
            row[BLANK] = 0.;
        }
        let mut path = vec![];
        let mut old = vec![];
        for (i, w) in chain.words.iter().enumerate() {
            let at = match i {
                3 => 190,
                22 => 1220,
                0..3 => 64 + [0, 30, 66][i],
                4..22 => 300 + 140 * ((i - 4) / 3) as u32 + [0, 30, 66][(i - 4) % 3],
                _ => 1320 + [0, 30, 66][i - 23],
            };
            let slip = if (10..16).contains(&i) { 26 } else { 0 };
            sung.events[at as usize / 2] = [4., 5.];
            for (j, &code) in chain.codes[w.at..w.at + w.len].iter().enumerate() {
                let frame = at + 3 * j as u32;
                sung.letters[frame as usize][BLANK] = -9.;
                sung.letters[frame as usize][code as usize] = -0.02;
                path.push((frame - slip, frame - slip + 1));
            }
            old.push(Place {
                from: at - slip,
                to: at - slip + 20,
                heard: -1.,
            });
        }
        (chain, sung, path, old)
    }

    #[test]
    fn corrects_a_slip_and_refits_the_letters_without_crossing_a_neighbor() {
        let (chain, sung, path, old) = example();
        let mut repairs = HashMap::new();
        let revised = refine(&chain, &sung, &path, &old, -3., &mut repairs).unwrap();
        assert!(repairs.is_empty());
        for (i, p) in revised.places.iter().enumerate() {
            let expected = old[i].from + if (10..16).contains(&i) { 26 } else { 0 };
            assert!(p.from.abs_diff(expected) <= 2);
            assert_eq!(p.from, revised.path[chain.words[i].at].0);
            assert!(p.from < p.to);
        }
        assert!(revised.path.windows(2).all(|p| p[0].1 <= p[1].0));
        repairs.insert(10, old[10..13].to_vec());
        assert!(refine(&chain, &sung, &path, &old, -3., &mut repairs).is_none());
    }

    #[test]
    fn a_weak_line_cannot_block_a_run_when_its_repair_belongs_to_the_previous_copy() {
        let (chain, sung, _, mut old) = example();
        let times: Vec<_> = old[4..22].iter().map(|p| p.from).collect();
        let mut repairs = HashMap::from([(10, old[7..10].to_vec())]);
        let accepted = |data: &[Place], fixed: &HashMap<usize, Vec<Place>>| {
            let source = Repetitions {
                chain: &chain,
                sung: &sung,
                original: data,
                least: -3.,
            };
            let run = source.repeated(4, 3).unwrap();
            source.preserve(&run, times.clone(), 140, fixed).is_some()
        };
        assert!(!accepted(&old, &repairs));
        for p in &mut old[10..13] {
            p.heard = -40.;
        }
        assert!(accepted(&old, &repairs));
        repairs.get_mut(&10).unwrap()[2].from += 20;
        assert!(!accepted(&old, &repairs));
    }

    #[test]
    fn restoring_a_missing_run_needs_both_edges_and_independent_examples() {
        let (chain, mut sung, path, mut old) = example();
        for p in &mut old[4..22] {
            p.heard = -50.;
        }
        let mut repairs = HashMap::new();
        assert!(refine(&chain, &sung, &path, &old, -3., &mut repairs).is_some());
        assert_eq!(repairs.len(), 6);
        repairs.clear();
        old[0].heard = -120.;
        assert!(refine(&chain, &sung, &path, &old, -3., &mut repairs).is_none());
        old[0].heard = -1.;
        // The text claims one more repeat than the voice supplies.
        sung.letters[300..440].fill([-9.; KINDS]);
        sung.events[150..220].fill([-5.; 2]);
        assert!(refine(&chain, &sung, &path, &old, -3., &mut repairs).is_none());
        assert!(repairs.is_empty());
    }

    #[test]
    fn a_consistent_change_in_phrasing_wins_over_the_earlier_verse() {
        let (_, _, _, old) = example();
        let mut proposed: Vec<_> = old[4..22].iter().map(|p| p.from).collect();
        for start in proposed[2..].iter_mut().step_by(3) {
            *start += 30;
        }
        assert!(conflicts(&old[4..22], &proposed, 3));
        proposed[2] -= 30;
        assert!(!conflicts(&old[4..22], &proposed, 3));
    }

    #[test]
    fn spaced_calls_require_the_printed_count_and_leave_rests_empty() {
        let mut lines = vec!["steady"; 4];
        lines.push("wait");
        lines.extend(["steady"; 4]);
        let chain = Chain::of(&crate::formats::plain(&lines.join("\n"))).unwrap();
        let mut sung = Sung {
            letters: vec![[-9.; KINDS]; 2000],
            events: vec![[-5.; 2]; 1000],
            acoustic: vec![[0; 24]; 1000],
            ..Default::default()
        };
        let call = |song: &mut Sung, t: usize| {
            song.letters[t][SPACE as usize] = -0.02;
            song.events[t / 2] = [4., 5.];
            for j in 0..acoustic::FRAMES {
                song.acoustic[t / 2 + j - 12] =
                    std::array::from_fn(|k| ((j * 73 + k * 31) % 119) as i8);
            }
        };
        // The last two calls were squeezed onto a single long note.
        let old: Vec<_> = [100, 300, 500, 700, 900, 1200, 1600, 1800, 1890]
            .into_iter()
            .map(|from| Place {
                from,
                to: from + 15,
                heard: -1.,
            })
            .collect();
        let path = vec![(900, 915); chain.codes.len()];
        let search = |song: &Sung| {
            let source = Repetitions {
                chain: &chain,
                sung: song,
                original: &old,
                least: -3.,
            };
            let run = source.calls(5).unwrap();
            source.spaced(&run, &path)
        };
        for t in [1200, 1600, 1800] {
            call(&mut sung, t);
        }
        assert!(search(&sung).is_none());
        call(&mut sung, 1000);
        assert_eq!(search(&sung).unwrap().0, [1000, 1200, 1600, 1800]);
        call(&mut sung, 1400);
        assert!(search(&sung).is_none());
    }

    #[test]
    fn a_matching_two_word_call_can_support_one_quiet_attack() {
        let mut lines = vec!["morning bell"; 4];
        lines.push("wait");
        lines.extend(["morning bell"; 4]);
        let chain = Chain::of(&crate::formats::plain(&lines.join("\n"))).unwrap();
        let mut sung = Sung {
            letters: vec![[-9.; KINDS]; 2000],
            events: vec![[-5.; 2]; 1000],
            acoustic: vec![[0; 24]; 1000],
            ..Default::default()
        };
        let mut old = Vec::new();
        for from in [100, 300, 500, 700, 900, 1200, 1600, 1800, 1890] {
            old.push(Place {
                from,
                to: from + 10,
                heard: -1.,
            });
            if from != 900 {
                old.push(Place {
                    from: from + 40,
                    to: from + 50,
                    heard: -1.,
                });
            }
        }
        let path = vec![(900, 915); chain.codes.len()];
        let search = |song: &Sung| {
            let source = Repetitions {
                chain: &chain,
                sung: song,
                original: &old,
                least: -3.,
            };
            let run = source.calls(9).unwrap();
            source.spaced(&run, &path)
        };
        for t in [1000, 1200, 1600, 1800] {
            for j in 0..acoustic::FRAMES {
                sung.acoustic[t / 2 + j - 12] =
                    std::array::from_fn(|k| ((j * 73 + k * 31) % 119) as i8);
            }
            for at in [t, t + 40] {
                sung.letters[at][SPACE as usize] = -0.08;
                if t != 1000 {
                    sung.events[at / 2] = [4., 5.];
                }
            }
        }
        assert!(search(&sung).is_none());
        sung.events[520] = [4., 5.];
        assert_eq!(
            search(&sung).unwrap().0,
            [1000, 1040, 1200, 1240, 1600, 1640, 1800, 1840]
        );
        sung.letters[1000][SPACE as usize] = -9.;
        assert!(search(&sung).is_none());
    }

    #[test]
    fn a_slipped_response_needs_a_voice_in_every_copy() {
        for chant in [false, true] {
            let phrase = if chant { "la la la la" } else { "call la la" };
            let chain = Chain::of(&crate::formats::plain(&[phrase; 6].join("\n"))).unwrap();
            let width = chain.words.len() / 6;
            let mut sung = Sung {
                letters: vec![[-9.; KINDS]; 1200],
                events: vec![[-5.; 2]; 600],
                ..Default::default()
            };
            // After three lines the alignment skips a beat (chant) or
            // a complete copy (call and response).
            let mut old = Vec::new();
            let mut expected = Vec::new();
            for (i, w) in chain.words.iter().enumerate() {
                let t = 100 + (i / width) * 120 + (i % width) * 30;
                expected.push(t as u32);
                sung.events[t / 2] = [4., 5.];
                for (j, &code) in chain.codes[w.at..w.at + w.len].iter().enumerate() {
                    sung.letters[t + 3 * j][code as usize] = -0.02;
                }
                let slip = if i < 3 * width {
                    0
                } else if chant {
                    30
                } else {
                    120
                };
                let from = t as u32 + slip;
                old.push(Place {
                    from,
                    to: from + 10,
                    heard: -1.,
                });
            }
            let align = |sung: &Sung, mut budget| {
                let source = Repetitions {
                    chain: &chain,
                    sung,
                    original: &old,
                    least: -3.,
                };
                let run = source.repeated(0, width).unwrap();
                if chant {
                    source.chant(&run, 120, &mut budget).map(|p| p.0)
                } else {
                    source.metered(&run, &[], 120, &mut budget).map(|p| p.1)
                }
            };
            assert!(align(&sung, 1).is_none());
            let times = align(&sung, 300_000).unwrap();
            assert_eq!(times.len(), expected.len());
            assert!(times.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2));
            sung.events[350..410].fill([-5.; 2]);
            sung.letters[700..820].fill([-9.; KINDS]);
            assert!(align(&sung, 300_000).is_none());
        }
    }
}
