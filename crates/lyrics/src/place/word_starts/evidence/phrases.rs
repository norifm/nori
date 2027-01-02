//! When the letter path skips several repetitions, use complete performances
//! elsewhere in the recording to recognize the phrase and count its returns.
use super::super::{ms, LyricLine, TICK};
use super::{median, missing::install, Evidence};
use std::ops::Range;

const MAX_WORDS: usize = 12;
const MAX_COPIES: usize = 16;

fn tick(time: i64) -> usize {
    (time as f32 / TICK).round() as usize
}

// Infer the number of copies from the recording before consulting the
// printed count. Require convincing endpoints as well as a steady period.
fn pattern(scores: &[f32], width: f32) -> Option<Vec<usize>> {
    let top = scores.iter().copied().fold(0., f32::max);
    let mut peaks: Vec<_> = (1..scores.len().saturating_sub(1))
        .filter(|&i| {
            scores[i] >= 0.12_f32.max(top * 0.4)
                && scores[i] > scores[i - 1]
                && scores[i] >= scores[i + 1]
        })
        .collect();
    peaks.sort_unstable_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    let mut strong = Vec::new();
    for at in peaks {
        if strong.iter().all(|&b| at.abs_diff(b) >= 4) {
            strong.push(at);
        }
        if strong.len() == 36 {
            break;
        }
    }
    let mut best = 0.;
    let mut runner = 0.;
    let mut result = Vec::new();
    for &first in &strong {
        for &last in &strong {
            if last <= first {
                continue;
            }
            for n in 4..=MAX_COPIES {
                let step = (last - first) as f32 / (n - 1) as f32;
                if step < 12_f32.max(width * 1.25) || step > 150_f32.min(width * 4.) {
                    continue;
                }
                let mut times = [0; MAX_COPIES];
                let mut sum = 0.;
                for (j, t) in times.iter_mut().enumerate().take(n) {
                    let k = first + (j as f32 * step).round() as usize;
                    *t = (k - 1..=k + 1).max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
                    sum += scores[*t];
                }
                let span = &times[..n];
                let mean = sum / n as f32;
                if mean < 0.20
                    || scores[first].min(scores[last]) < mean * 0.8
                    || span.iter().any(|&i| scores[i] < 0.10)
                {
                    continue;
                }
                let cost = (sum - 0.125 * n as f32) / (n as f32).sqrt();
                if cost > best {
                    runner = best;
                    best = cost;
                    result.clear();
                    result.extend_from_slice(span);
                } else if cost > runner {
                    runner = cost;
                }
            }
        }
    }
    (best > 0.26 && runner < best * 0.99).then_some(result)
}

impl Evidence<'_> {
    fn same_phrase(&self, unit: &Range<usize>, other: usize) -> bool {
        other + unit.len() <= self.starts.len()
            && unit
                .clone()
                .enumerate()
                .all(|(j, i)| self.code(i) == self.code(other + j))
    }

    // A tune can still match after the user-supplied spelling changes in
    // every copy. Verify each word on its strongest independent occurrences.
    fn spoken(&self, index: usize) -> bool {
        if self.heard(index) < -2.6 {
            return false;
        }
        let word = &self.chain.words[index];
        let supported = (word.at + 1..word.at + word.len)
            .filter(|&j| {
                let code = self.chain.codes[j] as usize;
                let (lo, hi) = self.path[j];
                let Some(frame) = self.audio.letters[lo as usize..hi as usize]
                    .iter()
                    .max_by(|a, b| a[code].total_cmp(&b[code]))
                else {
                    return false;
                };
                frame[2..]
                    .iter()
                    .all(|&x| x <= frame[code] + std::f32::consts::LN_2)
            })
            .count();
        supported * 3 >= 2 * (word.len - 1)
    }

    fn confirms_text(&self, unit: &Range<usize>, end: usize, times: &[Option<i64>]) -> bool {
        unit.clone().all(|j| {
            let Some(occurrences) = self.groups.get(self.code(j)) else {
                return false;
            };
            let mut clear = false;
            let mut heard = 0;
            let mut count = 0;
            for &i in occurrences.iter().take(100) {
                if (unit.start..end).contains(&i) || times[i].is_none() {
                    continue;
                }
                count += 1;
                if self.spoken(i) {
                    clear |= self.heard(i) >= -1.8;
                    heard += 1;
                }
            }
            clear && heard >= 3 && heard * 2 >= count
        })
    }

    fn identify(
        &self,
        unit: &Range<usize>,
        end: usize,
        times: &[Option<i64>],
        limits: Range<i64>,
    ) -> Option<Vec<i64>> {
        if !self.confirms_text(unit, end, times) {
            return None;
        }
        let mut donors: Vec<_> = self
            .groups
            .get(self.code(unit.start))?
            .iter()
            .copied()
            .filter(|&j| {
                (j >= end || j + unit.len() <= unit.start)
                    && self.same_phrase(unit, j)
                    && !times[j..j + unit.len()].contains(&None)
            })
            .take(8)
            .collect();
        if donors.len() < 3 {
            return None;
        }
        let offset = |i: usize, j: usize| times[i + j].unwrap() - times[i].unwrap();
        let delta: Vec<_> = (0..unit.len())
            .map(|j| {
                let mut row: Vec<_> = donors.iter().map(|&i| offset(i, j)).collect();
                median(&mut row)
            })
            .collect();
        if delta
            .windows(2)
            .any(|p| !(95..=1000).contains(&(p[1] - p[0])))
        {
            return None;
        }
        donors.retain(|&i| {
            delta
                .iter()
                .enumerate()
                .all(|(j, &d)| offset(i, j).abs_diff(d) <= 120)
        });
        let width = *delta.last()? as f32 / TICK;
        let first = tick(limits.start);
        let limit = tick(limits.end);
        if donors.len() < 3
            || !(8.0..=50.).contains(&width)
            || limit.saturating_sub(first) <= width.ceil() as usize
            || limit - first > 1600
        {
            return None;
        }

        // Average the confirmed voices first. This keeps the cost of the
        // search independent of the number of copies in the recording.
        let frames = &self.audio.word_features;
        let patch = |k: usize| {
            let at = k.checked_sub(3)?;
            frames
                .get(at..at + 19)
                .map(super::acoustic::centered::<19, 192>)
        };
        let mut template = [[0.; 192]; 19];
        for &i in &donors {
            let part = patch(tick(times[i]?))?;
            for (dst, &v) in template
                .as_flattened_mut()
                .iter_mut()
                .zip(part.as_flattened())
            {
                *dst += v / donors.len() as f32;
            }
        }
        let scores: Vec<_> = (first..limit - width.round() as usize)
            .map(|k| patch(k).map_or(0., |p| super::acoustic::similarity(&template, &p)))
            .collect();
        let bases = pattern(&scores, width)?;
        if bases.len() * unit.len() != end - unit.start {
            return None;
        }
        let mut out = Vec::new();
        for k in bases {
            let base = ((k + first) as f32 * TICK).round() as i64;
            out.extend(delta.iter().map(|d| base + d));
        }
        out.windows(2).all(|p| p[1] - p[0] >= 80).then_some(out)
    }

    pub(in super::super) fn phrases(&self, lines: &mut [LyricLine], accepted: &[Option<i64>]) {
        if lines.len() < 2 || lines.iter().all(|l| !l.words.is_empty()) {
            return;
        }
        let length = ms(self.audio.letters.len() as u32);
        let mut offsets = vec![0];
        let mut path = Vec::new();
        for row in self.chain.words.chunk_by(|a, b| a.line == b.line) {
            offsets.push(offsets.last().unwrap() + row.len());
        }
        let mut front = 0;
        let mut budget = 2;
        while front < lines.len() && budget > 0 {
            let start = offsets[front];
            let left = front;
            front += 1;
            let Some(next) = (start + 1..(start + MAX_WORDS + 1).min(self.starts.len()))
                .find(|&j| self.code(j) == self.code(start))
            else {
                continue;
            };
            if next - start < 3
                || self.code(start) == self.code(next - 1)
                || (start + 1..next - 1).any(|j| self.code(j) == self.code(next - 1))
            {
                continue;
            }
            let first = start..next;
            // Do not retry a suffix of a rejected run. Its first copy
            // could otherwise count as a donor for the remaining copies.
            if start >= first.len() && self.same_phrase(&first, start - first.len()) {
                continue;
            }
            let mut end = first.end;
            while end < start + MAX_COPIES * first.len() && self.same_phrase(&first, end) {
                end += first.len();
            }
            if end - start < 4 * first.len() || self.same_phrase(&first, end) {
                continue;
            }
            let Ok(right) = offsets.binary_search(&end) else {
                continue;
            };
            if !lines[left..right].iter().any(|l| l.words.is_empty())
                || left > 0 && lines[left - 1].words.is_empty()
                || right < lines.len() && lines[right].words.is_empty()
            {
                continue;
            }
            front = right;
            budget -= 1;
            let begin = if left == 0 { 0 } else { lines[left - 1].end_ms };
            let limit = lines.get(right).map_or(length, |l| l.start_ms);
            let Some(result) = self.identify(&first, end, accepted, begin..limit) else {
                continue;
            };
            let mut updates = Vec::new();
            let mut valid = true;
            for i in left..right {
                let lo = offsets[i] - start;
                let hi = offsets[i + 1] - start;
                if lines[i].words.is_empty() {
                    let stop = if i + 1 == right || !lines[i + 1].words.is_empty() {
                        lines.get(i + 1).map_or(length, |l| l.start_ms)
                    } else {
                        result[hi]
                    };
                    if i > 0 && !lines[i - 1].words.is_empty() && lines[i - 1].end_ms > result[lo]
                        || result[hi - 1] >= stop
                    {
                        valid = false;
                        break;
                    }
                    let Some(rendered) = self.render_line(
                        &lines[i].text,
                        offsets[i],
                        &result[lo..hi],
                        stop,
                        &mut path,
                    ) else {
                        valid = false;
                        break;
                    };
                    updates.push((i, rendered));
                } else if result[lo..hi]
                    .iter()
                    .zip(&accepted[offsets[i]..offsets[i + 1]])
                    .any(|(t, u)| u.is_none_or(|v| t.abs_diff(v) > 100))
                {
                    valid = false;
                    break;
                }
            }
            if valid {
                for (i, words) in updates {
                    install(&mut lines[i], words);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::{places, KINDS};
    use super::super::super::{alignment, groups, Chain, LyricWord, Sung};
    use super::*;

    #[test]
    fn unrelated_or_ambiguous_pulses_cannot_supply_a_count() {
        assert!(pattern(&[], 10.).is_none());
        assert!(pattern(&[0.5; 180], 10.).is_none());
        let mut scores = [0.; 300];
        let first = [8, 36, 64, 92, 120];
        for i in first {
            scores[i] = 0.65;
        }
        assert_eq!(pattern(&scores, 10.).unwrap(), first);
        for i in first {
            scores[i + 145] = 0.65;
        }
        assert!(pattern(&scores, 10.).is_none());
    }

    #[test]
    fn a_repeated_passage_needs_both_the_spelling_and_the_recorded_count() {
        let phrase = "Wind turns north";
        let other = "Snow covers hills";
        let mut words = vec![phrase, other, phrase, other, phrase, other];
        words.extend([phrase; 5]);
        words.push(other);
        let mut lyrics = crate::formats::plain(&words.join("\n"));
        let chain = Chain::of(&lyrics).unwrap();
        let mut song = Sung {
            letters: vec![[-10.; KINDS]; 1600],
            events: vec![[-5.; 2]; 800],
            acoustic: vec![[0; 24]; 800],
            word_features: vec![[0; 192]; 400],
        };
        let mut path = Vec::new();
        let mut times = Vec::new();
        for row in &mut song.letters {
            row[0] = -0.02;
        }
        for (i, w) in chain.words.iter().enumerate() {
            let frame = 4 * (8 + w.line * 32 + (i % 3) * 5);
            let start_ms = ms(frame as u32);
            let end_ms = ms(frame as u32 + 18);
            let line = &mut lyrics.lines[w.line];
            if i % 3 == 0 {
                line.start_ms = start_ms;
            }
            line.end_ms = end_ms;
            times.push(Some(start_ms));
            if !(6..11).contains(&w.line) || w.line == 8 {
                line.words.push(LyricWord {
                    start_ms,
                    end_ms,
                    start: w.from as _,
                    end: w.to as _,
                });
            }
            song.events[frame / 2] = [4., 4.];
            for (j, &code) in chain.codes[w.at..w.at + w.len].iter().enumerate() {
                let t = frame + j * 2;
                song.letters[t][0] = -8.;
                song.letters[t][code as usize] = -0.02;
                path.push((t as u32, t as u32 + 1));
            }
        }
        let length = ms(song.letters.len() as u32);
        let accepted = alignment(&chain, &lyrics.lines, length).unwrap().time;
        let recover = |song: &Sung| {
            let places = places(&chain, song, &path);
            let evidence = Evidence::new(&chain, song, &path, &places);
            let mut rows = lyrics.lines.clone();
            evidence.phrases(&mut rows, &accepted);
            rows
        };
        let mut seed = 109u32;
        let mut example = [[0i8; 192]; 19];
        for item in example.as_flattened_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *item = (seed >> 24) as i8;
        }
        for i in [0, 2, 4, 6, 7, 8, 9] {
            let at = 5 + i * 32;
            song.word_features[at..at + 19].copy_from_slice(&example);
        }
        // Only four performances for five printed lines.
        assert_eq!(recover(&song), lyrics.lines);
        song.word_features[325..344].copy_from_slice(&example);
        let filled = recover(&song);
        assert_eq!(filled[8], lyrics.lines[8]);
        // The start and the relative delay are rounded independently.
        let actual = alignment(&chain, &filled, length).unwrap().time;
        for (t, expected) in actual.iter().zip(times) {
            assert!(t.unwrap().abs_diff(expected.unwrap()) <= 1);
        }
        assert_eq!(groups(&filled[9]).count(), 3);
        // With two outside performances, the first accepted copy
        // inside the run cannot serve as a third independent witness.
        let mut partial = filled.clone();
        for row in [4, 5, 7, 8, 9, 10] {
            partial[row].words.clear();
        }
        let times = alignment(&chain, &partial, length).unwrap().time;
        let places = places(&chain, &song, &path);
        let evidence = Evidence::new(&chain, &song, &path, &places);
        let before = partial.clone();
        evidence.phrases(&mut partial, &times);
        assert_eq!(partial, before);
        // Keep the melody but remove the spelling of one distinct word.
        for i in [1, 7, 13] {
            let w = &chain.words[i];
            let rest = w.at + 1..w.at + w.len;
            for (at, &code) in path[rest.clone()].iter().zip(&chain.codes[rest]) {
                song.letters[at.0 as usize][code as usize] = -9.;
            }
        }
        assert_eq!(recover(&song), lyrics.lines);
    }
}
