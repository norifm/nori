//! Resolve the remaining plain-text passages after all checks and repairs.
//! A guessed attack may fill a gap, but must never become evidence for a repeat.
use super::super::{RATE, utf16_at, voiced_end};
use super::evidence::Evidence;
use super::{Chain, Distribution, LyricLine, LyricWord, Peak, Sung, Word, fragments, ms, refit};
use std::cmp::Reverse;
use std::collections::HashMap;

#[derive(Default)]
pub(in super::super) struct Alternatives {
    peaks: Vec<Vec<Peak>>,
}

#[derive(Clone, Copy)]
struct Choice {
    time: i64,
    score: f32,
    parent: usize,
}

// Freeze the reference starts before filling any gaps. Repeated words such as
// "the" only help when an adjacent word repeats too.
struct Repeats<'a> {
    song: &'a Sung,
    codes: Vec<&'a [u8]>,
    copies: HashMap<&'a [u8], Vec<(usize, i64)>>,
    remaining: usize,
}

impl<'a> Repeats<'a> {
    fn new(chain: &'a Chain, song: &'a Sung, time: &[Option<i64>]) -> Self {
        let mut codes = Vec::with_capacity(time.len());
        let mut copies = HashMap::<_, Vec<_>>::new();
        for (i, (w, &start)) in chain.words.iter().zip(time).enumerate() {
            let code = &chain.codes[w.at..w.at + w.len];
            codes.push(code);
            if let Some(t) = start {
                copies.entry(code).or_default().push((i, t));
            }
        }
        // Bound comparisons even on a long chant with hundreds of copies.
        Self {
            song,
            codes,
            copies,
            remaining: 4096,
        }
    }

    fn support(&mut self, i: usize, row: &mut [Choice]) {
        if row.len() < 2 || self.remaining < row.len() || self.codes.is_empty() {
            return;
        }
        let Some(copies) = self.copies.get(self.codes[i]) else {
            return;
        };
        let mut matches = Vec::new();
        for &(j, t) in copies {
            let distance = i.abs_diff(j);
            if distance <= 2 {
                continue;
            }
            let before = self.codes[..i]
                .iter()
                .rev()
                .zip(self.codes[..j].iter().rev());
            let after = self.codes[i + 1..].iter().zip(&self.codes[j + 1..]);
            let context = before.take(3).take_while(|(a, b)| a == b).count()
                + after.take(3).take_while(|(a, b)| a == b).count();
            if context > 0 {
                matches.push((Reverse(context), distance, j, t));
            }
        }
        matches.sort_unstable();
        matches.truncate(8.min(self.remaining / row.len()));
        self.remaining -= matches.len() * row.len();
        for candidate in row {
            let best = matches
                .iter()
                .map(|&(_, _, _, t)| Evidence::word_similarity(self.song, candidate.time, t))
                .fold(0.28, f32::max);
            candidate.score += 9. * (best - 0.28);
        }
    }
}

// Faint vocals can drop below the detector for one or two observations.
// Bridge those dips only if a sustained voice resumes before the next word.
fn through_dips(sung: &Sung, mut end: i64, limit: i64) -> i64 {
    let stop = (limit as f64 * RATE / 1000.).round() as u32;
    let active = |i: usize| sung.events.get(i).is_some_and(|e| e[0] > 0.);
    let mut at = (end as f64 * RATE / 1000.).round() as usize / 2;
    while at > 0 && active(at - 1) && !active(at) {
        let Some(next) = (at + 1..=at + 2).find(|&i| active(i)) else {
            break;
        };
        let until = voiced_end(sung, (2 * next) as u32, stop);
        if until < (2 * next + 8) as u32 {
            break;
        }
        end = ms(until).min(limit);
        at = until as usize / 2;
    }
    end
}

impl Alternatives {
    pub(super) fn hear(
        &mut self,
        n: usize,
        i: usize,
        start: i32,
        scores: &[[f32; 2]],
    ) -> Option<Peak> {
        if self.peaks.is_empty() {
            self.peaks.resize_with(n, Vec::new);
        }
        let mut d = Distribution::new(scores);
        self.peaks[i].extend((0..10).map_while(|_| d.take(start, scores)));
        self.peaks[i].first().copied()
    }

    // One joint path through the entire passage. Two weak words can share
    // their strongest peak, so the second choice of either can matter.
    fn ordered(
        &self,
        words: &[Word],
        first: usize,
        path: &[(u32, u32)],
        left: i64,
        right: i64,
        repeats: &mut Repeats<'_>,
    ) -> Vec<i64> {
        let n = words.len();
        let gap = ((right - left) / (n as i64 + 1)).clamp(1, 70);
        let mut fallback = left;
        let mut rows: Vec<Vec<Choice>> = Vec::with_capacity(n);
        for (i, w) in words.iter().enumerate() {
            let at = ms(path[w.at].0);
            let low = left + gap * i as i64;
            let high = right - gap * (n - i) as i64;
            // Keep a feasible path even if a corrected neighbor has moved
            // inside the original letter alignment.
            fallback = at.clamp(fallback, high);
            let mut row = Vec::new();
            let peaks = self.peaks.get(first + i).into_iter().flatten().copied();
            for p in peaks.chain([Peak {
                time: fallback,
                probability: 0.08,
            }]) {
                if !(low..=high).contains(&p.time) {
                    continue;
                }
                let distance = at.abs_diff(p.time) as f32;
                let local = p.probability.ln() - 0.15 * (distance / 240.).ln_1p();
                let mut best = Choice {
                    time: p.time,
                    score: local,
                    parent: 0,
                };
                if let Some(previous) = rows.last() {
                    let before = &words[i - 1];
                    let raw = at - ms(path[before.at].0);
                    best.score = f32::NEG_INFINITY;
                    for (k, c) in previous.iter().enumerate() {
                        let space = p.time - c.time;
                        if space < gap {
                            continue;
                        }
                        let rush = ((140 - space).max(0) as f32 / 70.).powi(2);
                        let pause = ((space - 650).max(0) as f32 / 600.).ln_1p();
                        let change = (space.abs_diff(raw) as f32 / 170.).ln_1p();
                        let cost = 0.45 * rush
                            + if before.line == w.line { 0.45 } else { 0.06 } * pause
                            + 0.15 * change;
                        let score = local + c.score - cost;
                        if score > best.score {
                            best.score = score;
                            best.parent = k;
                        }
                    }
                }
                if best.score.is_finite() {
                    row.push(best);
                }
            }
            repeats.support(first + i, &mut row);
            fallback += gap;
            rows.push(row);
        }
        let mut times = vec![0; n];
        let last = &rows[n - 1];
        let mut k = (0..last.len())
            .max_by(|&a, &b| last[a].score.total_cmp(&last[b].score))
            .unwrap();
        for i in (0..n).rev() {
            times[i] = rows[i][k].time;
            k = rows[i][k].parent;
        }
        times
    }

    pub(in super::super) fn fill(
        &self,
        chain: &Chain,
        sung: &Sung,
        path: &[(u32, u32)],
        lines: &mut [LyricLine],
    ) {
        if lines.iter().all(|l| !l.words.is_empty()) {
            return;
        }
        // Render omits headings, so use the same groups as the first pass.
        let mut offsets = vec![0];
        for words in chain.words.chunk_by(|a, b| a.line == b.line) {
            offsets.push(offsets.last().unwrap() + words.len());
        }
        debug_assert_eq!(offsets.len(), lines.len() + 1);
        let mut line = 0;
        let mut local = Vec::new();
        let duration = ms(sung.letters.len() as u32);
        let starts = if self.peaks.is_empty() {
            None
        } else {
            super::alignment(chain, lines, duration)
        };
        let mut repeats = Repeats::new(chain, sung, starts.as_ref().map_or(&[], |a| &a.time));
        while line < lines.len() {
            if !lines[line].words.is_empty() {
                line += 1;
                continue;
            }
            let mut start = line;
            while line < lines.len() && lines[line].words.is_empty() {
                line += 1;
            }
            let (left, right) = loop {
                let right = lines.get(line).map_or(duration, |l| l.start_ms);
                let count = (offsets[line] - offsets[start]) as i64;
                let left = start.checked_sub(1).map_or(0, |i| lines[i].end_ms);
                // Share a tight interval with the last held syllable before
                // resorting to word lengths of just a few milliseconds.
                if start > 0 && right - left < 70 * count {
                    let before = &mut lines[start - 1];
                    if let Some(last) = before.words.last_mut() {
                        let room = ((right - last.start_ms) / (count + 1)).clamp(1, 70);
                        let end = right - room * count;
                        if last.start_ms < end && end < left {
                            last.end_ms = end;
                            before.end_ms = end;
                            break (end, right);
                        }
                    }
                }
                if right - left >= count {
                    break (left, right);
                }
                // Reopen a conflicting neighbor only if even that cannot fit.
                if start > 0 {
                    start -= 1;
                } else if line < lines.len() {
                    line += 1;
                } else {
                    // A valid letter path has at least one frame per word.
                    return;
                }
            };
            let first = offsets[start];
            let words = &chain.words[first..offsets[line]];
            for target in &mut lines[start..line] {
                target.words.clear();
            }
            let times = self.ordered(words, first, path, left, right, &mut repeats);
            let mut i = start;
            for (j, w) in words.iter().enumerate() {
                if j > 0 && words[j - 1].line != w.line {
                    i += 1;
                }
                let target = &mut lines[i];
                let begin = times[j];
                let limit = times.get(j + 1).copied().unwrap_or(right);
                let from = ms(path[w.at].0);
                let through = path[w.at + w.len - 1].1;
                let next = path
                    .get(w.at + w.len)
                    .map_or(sung.letters.len() as u32, |p| p.0);
                let held = ms(voiced_end(sung, through, next)) - from;
                let mut span = LyricWord {
                    start_ms: begin,
                    end_ms: (begin + held.max(100)).min(limit),
                    start: utf16_at(&target.text, w.from),
                    end: utf16_at(&target.text, w.to),
                };
                if target.words.is_empty() {
                    target.start_ms = begin;
                }
                if begin == from && ms(through) <= limit {
                    fragments(
                        &mut target.words,
                        sung,
                        &target.text[w.from..w.to],
                        &path[w.at + 1..w.at + w.len],
                        span,
                    );
                } else {
                    local.resize(chain.codes.len(), (0, 0));
                    if let Some(end) = refit(
                        sung,
                        chain,
                        &mut local,
                        first + j,
                        begin,
                        limit,
                        span.end_ms,
                    )
                    .filter(|&t| t > begin)
                    {
                        // A weak single letter may refit to just two frames.
                        span.end_ms = end.max(begin + 100).min(limit);
                        fragments(
                            &mut target.words,
                            sung,
                            &target.text[w.from..w.to],
                            &local[w.at + 1..w.at + w.len],
                            span,
                        );
                    } else {
                        target.words.push(span);
                    }
                }
                let last = target.words.last_mut().unwrap();
                last.end_ms = through_dips(sung, last.end_ms, limit);
                target.end_ms = last.end_ms;
            }
        }
    }
}
