//! A quiet word can leave its whole line without highlights. Test proposed
//! starts only after all the accepted words have found their final positions.
use super::super::super::{evidence, utf16_at, LINE_BELOW};
use super::super::{fragments, ms, refit, LyricLine, LyricWord, Onset, Peak};
use super::{median, Evidence};
use std::ops::Range;

struct Recovery<'a> {
    starts: &'a [Option<i64>],
    peaks: &'a [Peak],
    least: f32,
    budget: usize,
}

impl Recovery<'_> {
    // A second pass over the same refrain is only a witness when the delay
    // can be measured on *other*, already accepted words. Adjacent copies
    // can have the same rhythm while referring to different verses.
    fn repeat(&mut self, audio: &Evidence<'_>, range: Range<usize>) -> Option<bool> {
        let start = range.start;
        let n = range.len();
        let Some(copies) = audio.groups.get(audio.code(start)) else {
            return Some(false);
        };
        let count = self.starts.len();
        let same = |other: usize| {
            other + n <= count && (0..n).all(|j| audio.code(start + j) == audio.code(other + j))
        };
        // A chain of identical calls does not identify which one was skipped.
        if start.checked_sub(n).is_some_and(same) || same(start + n) {
            return Some(false);
        }
        let mut repeated = false;
        for &other in copies {
            let Some(budget) = self.budget.checked_sub(n) else {
                return Some(false);
            };
            self.budget = budget;
            if other == start || !same(other) {
                continue;
            }
            repeated = true;
            if start.abs_diff(other) <= n {
                continue;
            }
            // A shorter transcription of identical calls fits either
            // end of a longer one. The delay does not resolve that choice.
            let shared =
                |i: usize, j: usize| i < count && j < count && audio.code(i) == audio.code(j);
            let begins_inside = |i: usize| i > 0 && shared(i - 1, i);
            if shared(start, start + 1) && begins_inside(start) != begins_inside(other)
                || shared(start + n - 2, start + n - 1)
                    && shared(start + n - 1, start + n) != shared(other + n - 1, other + n)
            {
                continue;
            }
            let mut offsets = Vec::new();
            for forward in [true, false] {
                for step in 0..10 {
                    let neighbor = |k: usize| {
                        if forward {
                            Some(k + n + step).filter(|&j| j < count)
                        } else {
                            k.checked_sub(step + 1)
                        }
                    };
                    let (Some(a), Some(b)) = (neighbor(start), neighbor(other)) else {
                        break;
                    };
                    let (Some(t), Some(u)) = (self.starts[a], self.starts[b]) else {
                        break;
                    };
                    if audio.code(a) != audio.code(b) {
                        break;
                    }
                    offsets.push(t - u);
                }
            }
            if offsets.len() < 2 {
                continue;
            }
            let delay = median(&mut offsets);
            if offsets.iter().filter(|t| t.abs_diff(delay) <= 100).count() * 4 < 3 * offsets.len() {
                continue;
            }
            let donor = |j: usize| self.starts[other + j].unwrap_or(self.peaks[other + j].time);
            if !(0..n).all(|j| {
                (self.starts[other + j].is_some() || self.peaks[other + j].probability >= 0.4)
                    && (donor(j) + delay).abs_diff(self.peaks[start + j].time) <= 140
            }) {
                continue;
            }
            let Some(budget) = self.budget.checked_sub(n * 24) else {
                return Some(false);
            };
            self.budget = budget;
            let fit: f32 = (0..n)
                .map(|j| audio.onset_match(donor(j), self.peaks[start + j].time))
                .sum();
            if fit >= 0.30 * n as f32 {
                return Some(true);
            }
        }
        repeated.then_some(false)
    }

    // Find fully timed performances of the response, each followed by a
    // usable anchor. A longer run of identical syllables is also a plausible
    // match unless the pickup identifies which part was supplied.
    fn responses(
        &mut self,
        audio: &Evidence<'_>,
        line: &Range<usize>,
        start: usize,
    ) -> Option<Vec<usize>> {
        let n = line.end - start;
        let mut donors = Vec::new();
        let mut longer = false;
        let repeated = audio.code(start + 1) == audio.code(start + 2);
        for &j in audio.groups.get(audio.code(start))? {
            self.budget = self.budget.checked_sub(n)?;
            if j + n >= self.starts.len() {
                continue;
            }
            if repeated
                && !longer
                && audio.code(j + 1) == audio.code(start + 1)
                && (1..n).all(|t| audio.code(j + 1 + t) == audio.code(start + t))
            {
                longer = true;
            }
            if donors.len() < 6
                && (j + n < line.start || j >= line.end)
                && !self.starts[j..=j + n].contains(&None)
                && (1..n).all(|t| audio.code(start + t) == audio.code(j + t))
            {
                donors.push(j);
            }
            if donors.len() == 6 && (!repeated || longer) {
                break;
            }
        }
        let identified = |&j: &usize| j > 0 && audio.code(j - 1) == audio.code(start - 1);
        (donors.len() >= 2 && (!longer || donors.iter().any(identified))).then_some(donors)
    }

    fn cadence(
        &mut self,
        audio: &Evidence<'_>,
        donors: &[usize],
        reply: &mut [Peak],
        right: i64,
    ) -> bool {
        let n = reply.len();
        // responses() checked the complete slice including its right anchor.
        let offset = |j: usize, t: usize| self.starts[j + t].unwrap() - self.starts[j + n].unwrap();
        let mut times = Vec::with_capacity(donors.len());
        for (t, peak) in reply.iter_mut().enumerate() {
            times.clear();
            times.extend(donors.iter().map(|&j| offset(j, t)));
            peak.time = right + median(&mut times);
        }
        let mut heard = 0;
        for &j in donors {
            if reply
                .iter()
                .enumerate()
                .any(|(t, p)| (right + offset(j, t)).abs_diff(p.time) > 100)
            {
                continue;
            }
            let Some(left) = self.budget.checked_sub(n * 72) else {
                return false;
            };
            self.budget = left;
            let score: f32 = reply
                .iter()
                .enumerate()
                .map(|(t, p)| audio.phrase_match(self.starts[j + t].unwrap(), p.time))
                .sum();
            if score > 0.38 * n as f32 {
                heard += 1;
                if heard == 2 {
                    return true;
                }
            }
        }
        false
    }

    // A clear lead-in can end in a quiet, familiar response. Measure
    // backwards from the next audible word, never an approximate line cue.
    fn ending(&mut self, audio: &Evidence<'_>, range: Range<usize>) -> Option<Vec<Peak>> {
        let n = range.len();
        if !(6..=18).contains(&n) {
            return None;
        }
        // The melody can repeat under different lyrics. A distinct word
        // in the middle needs some evidence for its own spelling.
        if (range.start + 1..range.end - 1).any(|i| {
            audio.code(i) != audio.code(i - 1)
                && audio.code(i) != audio.code(i + 1)
                && audio.heard(i) < self.least - 1.5
        }) {
            return None;
        }
        let right = self.starts.get(range.end).copied().flatten()?;
        let source = &self.peaks[range.clone()];
        for lead in 2..=n - 4 {
            let prefix = &source[..lead];
            let start = range.start + lead;
            if prefix.iter().enumerate().any(|(i, p)| {
                p.probability < 0.75
                    || p.time.abs_diff(ms(audio.places[range.start + i].from)) > 110
            }) {
                break;
            }
            if prefix.iter().map(|p| p.probability).sum::<f32>() < 0.88 * lead as f32
                || audio.code(start) == audio.code(start + 1)
                || audio.code(range.end - 1) == audio.code(range.end - 2)
                || audio.code(start) == audio.code(range.end - 1)
            {
                continue;
            }
            let Some(donors) = self.responses(audio, &range, start) else {
                continue;
            };
            let prefix_fits = (0..lead).all(|t| {
                let i = range.start + t;
                let letters = audio.chain.words[i].len - 1;
                audio.heard(i) >= self.least + if letters >= 4 { 0.5 } else { -0.2 }
                    || donors
                        .iter()
                        .filter(|&&j| j >= lead && audio.code(j - lead + t) == audio.code(i))
                        .count()
                        >= 2
            });
            if !prefix_fits {
                continue;
            }
            let mut prediction = source.to_vec();
            if self.cadence(audio, &donors, &mut prediction[lead..], right)
                && prediction[0].time >= 0
                && prediction
                    .windows(2)
                    .all(|p| (65..=2000).contains(&(p[1].time - p[0].time)))
            {
                return Some(prediction);
            }
        }
        None
    }

    fn confirms(&mut self, audio: &Evidence<'_>, range: Range<usize>) -> bool {
        let peaks = &self.peaks[range.clone()];
        let n = peaks.len();
        if !(2..=16).contains(&n)
            || range
                .clone()
                .all(|i| audio.code(i) == audio.code(range.start))
            || peaks.iter().any(|p| p.probability < 0.4)
            || peaks.iter().map(|p| p.probability).sum::<f32>() < 0.80 * n as f32
            || !peaks
                .windows(2)
                .all(|p| (78..=2000).contains(&(p[1].time - p[0].time)))
            // In a long pause both performances can pick the same
            // unrelated attack. Only trust a narrow peak in isolation.
            || peaks.windows(3).any(|p| {
                p[1].time-p[0].time>=900 && p[2].time-p[1].time>=900
                    && p[1].probability<0.9
            })
            || !range.clone().any(|i| audio.heard(i) >= self.least)
            || evidence(
                &audio.chain.words[range.clone()],
                &audio.places[range.clone()],
            ) < self.least - 0.8
        {
            return false;
        }
        let voiced = peaks
            .iter()
            .filter(|p| Onset::at(audio.audio, p.time).voice > 0.)
            .count();
        if voiced * 2 < n {
            return false;
        }
        if let Some(confirmed) = self.repeat(audio, range.clone()) {
            return confirmed;
        }
        // Without a second performance, require separate agreement from
        // every word, including its original spelling and vocal attack.
        n >= 4
            && voiced == n
            && audio.heard(range.start) >= self.least
            && peaks.iter().map(|p| p.probability).sum::<f32>() >= 0.90 * n as f32
            && range.clone().all(|i| {
                let p = self.peaks[i];
                let margin = audio.heard(i) - self.least;
                p.probability >= 0.80
                    && p.time.abs_diff(ms(audio.places[i].from)) <= 95
                    && margin >= -1.
                    && margin * (audio.chain.words[i].len - 1) as f32 >= -5.
            })
    }
}

impl Evidence<'_> {
    pub(in super::super) fn recover(
        &self,
        lines: &mut [LyricLine],
        starts: &[Option<i64>],
        peaks: &[Peak],
        refrains: &std::collections::BTreeMap<usize, [i64; 2]>,
    ) {
        let mut check = Recovery {
            starts,
            peaks,
            least: evidence(&self.chain.words, self.places) - LINE_BELOW,
            budget: 16000,
        };
        let duration = ms(self.audio.letters.len() as u32);
        let mut path = Vec::new();
        let mut at = 0;
        for (i, words) in self
            .chain
            .words
            .chunk_by(|x, y| x.line == y.line)
            .enumerate()
        {
            let first = at;
            at += words.len();
            if !lines[i].words.is_empty() {
                continue;
            }
            let left = if i == 0 { 0 } else { lines[i - 1].end_ms };
            let right = lines.get(i + 1).map_or(duration, |l| l.start_ms);
            let fits = |row: &[Peak]| {
                row[0].time >= (left - 70).max(0) && row.last().unwrap().time <= right - 50
            };
            let slow = self.isolated(first..at);
            if let Some(times) = slow
                .as_deref()
                .or_else(|| refrains.get(&first).map(|v| v.as_slice()))
                .filter(|v| v[0] >= left && v.last().unwrap() + 50 <= right)
            {
                let line = &mut lines[i];
                if let Some(rendered) = self.render_line(&line.text, first, times, right, &mut path)
                {
                    install(line, rendered);
                    continue;
                }
            }
            let mut proposed = &peaks[first..at];
            let other;
            if !fits(proposed) || !check.confirms(self, first..at) {
                let Some(row) = check.ending(self, first..at).filter(|row| fits(row)) else {
                    continue;
                };
                other = row;
                proposed = &other;
            }
            let times: Vec<_> = proposed.iter().map(|p| p.time.max(left)).collect();
            let line = &mut lines[i];
            if let Some(rendered) = self.render_line(&line.text, first, &times, right, &mut path) {
                install(line, rendered);
            }
        }
    }

    pub(super) fn render_line(
        &self,
        text: &str,
        first: usize,
        times: &[i64],
        right: i64,
        path: &mut Vec<(u32, u32)>,
    ) -> Option<Vec<LyricWord>> {
        let mut rendered = Vec::new();
        path.resize(self.chain.codes.len(), (0, 0));
        for (j, &start) in times.iter().enumerate() {
            let k = first + j;
            let w = &self.chain.words[k];
            let limit = times.get(j + 1).copied().unwrap_or(right);
            if limit - start < 50 {
                return None;
            }
            let end_ms = refit(
                self.audio,
                self.chain,
                path,
                k,
                start,
                limit,
                ms(self.places[k].to),
            )
            .filter(|&t| t > start)?;
            let span = LyricWord {
                start_ms: start,
                end_ms,
                start: utf16_at(text, w.from),
                end: utf16_at(text, w.to),
            };
            fragments(
                &mut rendered,
                self.audio,
                &text[w.from..w.to],
                &path[w.at + 1..w.at + w.len],
                span,
            );
        }
        (!rendered.is_empty()).then_some(rendered)
    }
}

pub(super) fn install(line: &mut LyricLine, rendered: Vec<LyricWord>) {
    line.start_ms = rendered[0].start_ms;
    line.end_ms = rendered.last().unwrap().end_ms;
    line.words = rendered;
}
