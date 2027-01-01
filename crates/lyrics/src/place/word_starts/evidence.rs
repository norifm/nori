//! Competing word starts in a short band around the existing letter path.
//! The features use the recording and the normalized chain, never source clocks.
mod isolated;
mod missing;
mod phrases;
mod pickups;
mod releases;
mod responses;
mod sections;

use super::super::{acoustic, Chain, Place, Sung, SPACE};
use std::collections::HashMap;

// Fixed input order of the packed model. Each candidate carries four groups
// of features: time gaps, local voice and letter evidence, alternative
// spellings of the neighboring words in time, and repetitions in this song.

pub(super) const N: usize = 16;
pub(super) const F: usize = 96;
type Echoes = [f32; 16];

struct Anchor {
    time: i32,
    donor: i32,
    features: Echoes,
}

fn median(values: &mut [i64]) -> i64 {
    values.sort_unstable();
    (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2
}

fn scale(x: f32) -> f32 {
    x.signum() * (1. + x.abs() / 8.).ln()
}

fn ratio(gap: i32) -> f32 {
    scale(gap as f32)
}

fn score(x: f32) -> f32 {
    x.max(-12.) * 0.3
}

pub(super) struct Band {
    pub time: [i32; N],
    pub feature: [[i8; F]; N],
}

pub(super) struct Evidence<'a> {
    chain: &'a Chain,
    audio: &'a Sung,
    path: &'a [(u32, u32)],
    places: &'a [Place],
    starts: Vec<i32>,
    // Largest syllable and word-boundary evidence in the neighborhood.
    onset: Vec<[f32; 3]>,
    attacks: Vec<f32>,
    groups: HashMap<&'a [u8], Vec<usize>>,
}

impl<'a> Evidence<'a> {
    pub(super) fn new(
        chain: &'a Chain,
        audio: &'a Sung,
        path: &'a [(u32, u32)],
        places: &'a [Place],
    ) -> Self {
        let starts: Vec<_> = places.iter().map(|p| p.from as i32).collect();
        let mut groups = HashMap::<&[u8], Vec<usize>>::new();
        for (i, w) in chain.words.iter().enumerate() {
            if w.len <= 24 {
                groups
                    .entry(&chain.codes[w.at..w.at + w.len])
                    .or_default()
                    .push(i);
            }
        }
        let event = |t: usize| audio.events.get(t / 2).copied().unwrap_or([-8.; 2]);
        let sigmoid = |v: f32| 1. / (1. + (-v).exp());
        let xs: Vec<_> = audio
            .letters
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let [v, s] = event(i);
                [row[SPACE as usize].exp(), sigmoid(s), sigmoid(v)]
            })
            .collect();
        let onset = (0..xs.len())
            .map(|i| {
                let mut max = [0f32; 3];
                for obs in &xs[i.saturating_sub(4)..(i + 5).min(xs.len())] {
                    for k in 0..3 {
                        max[k] = max[k].max(obs[k]);
                    }
                }
                max
            })
            .collect();
        let attacks = xs
            .iter()
            .map(|&[space, syllable, voice]| 2. * space + syllable + voice * 0.2)
            .collect();
        Self {
            chain,
            audio,
            path,
            places,
            starts,
            onset,
            attacks,
            groups,
        }
    }

    fn at(&self, index: usize) -> i32 {
        self.starts
            .get(index)
            .copied()
            .unwrap_or(self.onset.len() as i32)
    }

    fn code(&self, k: usize) -> &[u8] {
        let w = &self.chain.words[k];
        &self.chain.codes[w.at..w.at + w.len]
    }

    fn heard(&self, k: usize) -> f32 {
        self.places[k].heard / (self.chain.words[k].len - 1) as f32
    }

    fn peak(&self, t: i32) -> [f32; 3] {
        self.onset[t.clamp(0, self.onset.len() as i32 - 1) as usize]
    }

    fn similarity(&self, source: i32, target: i32) -> f32 {
        // The landmark network was trained with ten event frames of lead-in.
        Self::compare::<{ acoustic::FRAMES }, _>(&self.audio.acoustic, source / 2, target / 2, 10)
    }

    fn compare<const N: usize, const W: usize>(
        audio: &[[i8; W]],
        source: i32,
        target: i32,
        lead: i32,
    ) -> f32 {
        let patch = |t: i32| {
            let start = (t - lead).max(0) as usize;
            audio.get(start..start + N).map(acoustic::centered::<N, W>)
        };
        let Some(a) = patch(source) else { return 0. };
        (-2..=2)
            .filter_map(|k| patch(target + k))
            .map(|b| acoustic::similarity(&a, &b))
            .fold(-1., f32::max)
    }

    // A word's own placement cannot vote for the offset of its repetition.
    fn repetitions(&self, i: usize) -> Vec<Anchor> {
        let mut anchors: Vec<Anchor> = Vec::new();
        let Some(copies) = self.groups.get(self.code(i)) else {
            return anchors;
        };
        let m = self.starts.len();
        let t = self.starts[i];
        let mid = copies.partition_point(|&k| k < i);
        for &k in &copies[mid.saturating_sub(12)..(mid + 13).min(copies.len())] {
            let span = i.abs_diff(k);
            if span < 3 {
                continue;
            }
            let mut offsets = [0i32; 24];
            let mut n = 0;
            let limit = span.min(13);
            for d in 1..limit.min(i.min(k) + 1) {
                if self.code(i - d) != self.code(k - d) {
                    break;
                }
                offsets[n] = self.starts[i - d] - self.starts[k - d];
                n += 1;
            }
            let left = n;
            for d in 1..limit.min(m - i.max(k)) {
                if self.code(i + d) != self.code(k + d) {
                    break;
                }
                offsets[n] = self.starts[i + d] - self.starts[k + d];
                n += 1;
            }
            if n < 2 {
                continue;
            }
            let ordered = &mut offsets[..n];
            ordered.sort_unstable();
            let (mut lo, mut count) = (0, 0);
            let mut b = 0;
            for a in 0..n {
                while b < n && ordered[b] - ordered[a] <= 15 {
                    b += 1;
                }
                if b - a > count {
                    (lo, count) = (a, b - a);
                }
            }
            if count < 2 || count * 3 < n {
                continue;
            }
            let offset = ordered[lo + count / 2];
            let candidate = self.starts[k] + offset;
            if candidate < 1
                || candidate + 2 >= self.onset.len() as i32
                || candidate.abs_diff(t) > 1500
            {
                continue;
            }
            let other = self.starts[k];
            let [sep, atk, voice] = self.peak(other);
            let before = if k > 0 { other - self.at(k - 1) } else { 500 };
            let after = self.at(k + 1) - other;
            let strength = (count as f32).sqrt() * 0.5;
            let details = [
                1.,
                strength,
                count as f32 / n as f32,
                (left.min(n - left) as f32).min(4.) * 0.5,
                score(self.heard(k)),
                sep,
                atk,
                voice,
                ratio(before),
                ratio(after),
                (n as f32).sqrt() * 0.4,
                (ordered[lo + count - 1] - ordered[lo]) as f32 * 0.1,
                0.,
                0.,
                0.,
                0.,
            ];
            if let Some(anchor) = anchors.iter_mut().find(|a| a.time.abs_diff(candidate) <= 7) {
                let votes = anchor.features[15] + 1.;
                if strength + score(self.heard(k)) > anchor.features[1] + anchor.features[4] {
                    anchor.features = details;
                    anchor.time = candidate;
                    anchor.donor = other;
                }
                anchor.features[15] = votes;
            } else {
                anchors.push(Anchor {
                    time: candidate,
                    donor: other,
                    features: details,
                });
            }
        }
        for Anchor {
            time: q,
            donor,
            features,
        } in &mut anchors
        {
            let other = *donor;
            features[12] = self.similarity(other, *q);
            features[13] = if t.abs_diff(*q) > 6 {
                self.similarity(other, t)
            } else {
                features[12]
            };
            features[14] = if t.abs_diff(*q) > 6 {
                self.similarity(t, other + t - *q)
            } else {
                features[12]
            };
            features[15] = features[15].sqrt();
        }
        let utility = |x: &Echoes| x[1] + x[2] + x[12] + x[15] + 0.5 * x[4];
        anchors.sort_by(|x, y| utility(&y.features).total_cmp(&utility(&x.features)));
        anchors
    }

    // Score each possible start against the adjacent letter sequence, with
    // the opposite end free to move. A gap through another word costs more
    // than a short blank within a held note.
    fn profile(&self, lo: usize, hi: usize, code: &[u8], back: bool, wait: f32) -> Vec<f32> {
        let mut value = vec![0f32; hi - lo + 1];
        let mut next = vec![-1000f32; hi - lo + 1];
        if code.is_empty() || code.len() > 40 {
            return value;
        }
        for k in 0..code.len() {
            let ch = if back {
                code[k]
            } else {
                code[code.len() - 1 - k]
            } as usize;
            let mut rest = -1000f32;
            for j in (0..hi - lo).rev() {
                let t = if back { hi - 1 - j } else { lo + j };
                let row = &self.audio.letters[t];
                let emit = value[j + 1] + row[ch].max(-12.) - row[0].max(-3.);
                let skip = rest - wait + 0.65 * row[0].max(-2.);
                rest = emit.max(skip);
                next[j] = rest;
            }
            std::mem::swap(&mut value, &mut next);
            next[hi - lo] = -1000.;
        }
        if back {
            value.reverse();
        }
        let n = (code.len() as f32).sqrt();
        for x in &mut value {
            *x = (*x + code.len() as f32 * 2.) / n;
        }
        value
    }

    pub(super) fn band(&self, i: usize) -> Band {
        let mut out = Band {
            time: [-1; N],
            feature: [[0; F]; N],
        };
        let old = self.starts[i];
        let len = self.onset.len() as i32;
        let prev = if i == 0 { 0 } else { self.at(i - 1) };
        let next = self.at(i + 1);
        let w = &self.chain.words[i];
        let low = (prev - 70).min(old - 115).max(old - 660).max(0);
        let high = (next + 70).max(old + 115).min(old + 660).min(len - 1);
        let copies = self.repetitions(i);
        let mut candidates = Vec::with_capacity(N);
        candidates.push(old);
        for anchor in &copies {
            let t = anchor.time;
            if candidates.len() >= 6 {
                break;
            }
            if candidates.iter().all(|p| p.abs_diff(t) >= 7) {
                candidates.push(t);
            }
        }
        let mut scores = Vec::with_capacity(32);
        let signal = |t: i32| self.attacks[t as usize];
        let mut last = signal(low);
        for t in low + 1..high {
            let current = signal(t);
            if current >= last && current > signal(t + 1) && current > 0.15 {
                let price = (t.abs_diff(old) as f32 / 50.).ln_1p();
                scores.push((current - 0.42 * price, t));
            }
            last = current;
        }
        scores.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        for (_, t) in scores {
            if candidates.len() >= N {
                break;
            }
            if candidates.iter().all(|p| p.abs_diff(t) >= 7) {
                candidates.push(t);
            }
        }
        let lo = (*candidates.iter().min().unwrap() - 120).max(0) as usize;
        let hi = (*candidates.iter().max().unwrap() + 161).min(len) as usize;
        let ahead = &self.chain.codes[w.at + 1
            ..self
                .chain
                .words
                .get(i + 2)
                .map_or(self.chain.codes.len(), |u| u.at)];
        let before = if i > 0 { self.code(i - 1) } else { &[] };
        let word = &self.code(i)[1..];
        let long = self.profile(lo, hi, ahead, false, 0.06);
        let fast = self.profile(lo, hi, word, false, 0.26);
        let slow = self.profile(lo, hi, word, false, 0.035);
        let past = self.profile(lo, hi, before, true, 0.045);
        let columns = [&fast, &slow, &long, &past];
        let get = |idx: usize, t: i32| columns[idx][t as usize - lo + usize::from(idx != 3)];
        let best: [f32; 4] = std::array::from_fn(|r| {
            candidates
                .iter()
                .map(|&t| get(r, t))
                .fold(f32::NEG_INFINITY, f32::max)
        });
        let p2 = if i > 1 { self.at(i - 2) } else { 0 };
        let n2 = self.at(i + 2);
        let one = self.path[w.at + 1].0 as i32;
        let end = self.path[w.at + w.len - 1].1 as i32;
        let gap = (w.at + 1..w.at + w.len)
            .map(|p| self.path[p].0.saturating_sub(self.path[p - 1].1))
            .max()
            .unwrap_or(0);
        let close = |i: usize| {
            if i < self.starts.len() {
                score(self.heard(i))
            } else {
                0.
            }
        };
        let lead = self.chain.lines[w.at];
        let last = self.chain.lines[w.at + w.len];
        let frame = |t: i32| t.clamp(0, len - 1) as usize;
        let event = |t: i32| self.audio.events[frame(t) / 2];
        let sharp = |t: i32| self.audio.letters[frame(t)][SPACE as usize];
        let gap_before = if i == 0 {
            0
        } else {
            old - self.path[w.at - 1].1 as i32
        };
        for (k, &t) in candidates.iter().enumerate() {
            let mut row = [0f32; F];
            let before = t - prev;
            let after = next - t;
            let change = t - old;
            let original = k == 0;
            row[..16].copy_from_slice(&[
                original as u8 as f32,
                ratio(change),
                ratio(change.abs()),
                change as f32 / 40.,
                ratio(before),
                ratio(after),
                before as f32 / 22.,
                after as f32 / 22.,
                f32::from(before <= 0),
                f32::from(after <= 0),
                ratio(one - t),
                ratio(end - t),
                ratio(t - p2),
                ratio(n2 - t),
                ratio(next - prev),
                ratio((after - before).abs()),
            ]);
            row[16..32].copy_from_slice(&[
                w.len as f32 / 5.,
                f32::from(lead),
                f32::from(last),
                score(self.heard(i)),
                ratio(one - old),
                ratio(end - old),
                ratio(gap as i32),
                ratio(gap_before),
                ratio(prev - p2),
                ratio(old - prev),
                ratio(next - old),
                ratio(n2 - next),
                if i == 0 { 0. } else { close(i - 1) },
                close(i + 1),
                if i > 0 { self.peak(prev)[0] } else { 0. },
                if next < len { self.peak(next)[0] } else { 0. },
            ]);
            let [s, a, v] = self.peak(t);
            let [vox, atk] = event(t);
            let max_letter = |ch: usize, l: i32, r: i32| {
                (l..r)
                    .map(|z| self.audio.letters[frame(z)][ch])
                    .fold(-100f32, f32::max)
            };
            let first = word[0] as usize;
            let second = *word.get(1).unwrap_or(&word[0]) as usize;
            row[32..48].copy_from_slice(&[
                s,
                a,
                v,
                score(sharp(t)),
                vox * 0.4,
                atk * 0.4,
                score(max_letter(first, t - 1, t + 6)),
                score(max_letter(first, t, t + 16)),
                score(max_letter(second, t + 2, t + 18)),
                score(max_letter(first, t - 16, t)),
                score(max_letter(1, t - 15, t - 5)),
                score(max_letter(1, t + 6, t + 16)),
                signal(t),
                signal(frame(t - 3) as i32),
                signal(frame(t + 3) as i32),
                self.audio.letters[frame(t)][0].max(-5.),
            ]);
            for q in 0..4 {
                let value = get(q, t);
                let cmp = get(q, old);
                row[48 + q * 4..52 + q * 4].copy_from_slice(&[
                    value / 3.,
                    (value - cmp) / 2.,
                    (value - best[q]) / 2.,
                    (value - cmp).signum(),
                ]);
            }
            if let Some(anchor) = copies.iter().find(|a| a.time.abs_diff(t) <= 7) {
                row[64..80].copy_from_slice(&anchor.features);
            }
            for (j, dt) in [-24, -12, 12, 24].into_iter().enumerate() {
                let [h, y] = event(t + dt);
                let [s, a, _] = self.peak(t + dt);
                row[80 + 4 * j..84 + 4 * j].copy_from_slice(&[h * 0.4, y * 0.4, s, a]);
            }
            out.time[k] = t;
            out.feature[k] = row.map(|x| (x * 32.).round().clamp(-127., 127.) as i8);
        }
        out
    }
}

impl Evidence<'_> {
    // When the two performances have different pickups, adjacent matching
    // words can still identify a common beat. The disputed word gets no vote.
    fn delay(
        &self,
        a: usize,
        b: usize,
        time: &[Option<i64>],
        confidence: &[f32],
    ) -> Option<(i64, f32)> {
        let span = a.abs_diff(b).min(13);
        let mut offsets = [0i64; 24];
        let mut ids = [0usize; 24];
        let mut n = 0;
        for sign in [-1, 1] {
            for d in 1..span {
                let k = d as isize * sign;
                let x = a.wrapping_add_signed(k);
                let y = b.wrapping_add_signed(k);
                if x >= time.len() || y >= time.len() || self.code(x) != self.code(y) {
                    break;
                }
                if confidence[x].min(confidence[y]) > 0.3 {
                    offsets[n] = time[x]? - time[y]?;
                    ids[n] = x;
                    n += 1;
                }
            }
        }
        if n < 3 {
            return None;
        }
        let active = &offsets[..n];
        let peak = *active
            .iter()
            .rev()
            .max_by_key(|&&x| active.iter().filter(|&&y| x.abs_diff(y) < 102).count())?;
        let mut agree = 0;
        let mut distinct = false;
        let (mut before, mut after) = (false, false);
        for k in 0..n {
            if peak.abs_diff(offsets[k]) >= 102 {
                continue;
            }
            if agree > 0 && self.code(ids[0]) != self.code(ids[k]) {
                distinct = true;
            }
            before |= ids[k] < a;
            after |= ids[k] > a;
            offsets[agree] = offsets[k];
            ids[agree] = ids[k];
            agree += 1;
        }
        if agree < 3 || agree * 2 < n || !distinct {
            return None;
        }
        let shifts = &mut offsets[..agree];
        shifts.sort_unstable();
        let delta = (shifts[agree / 2] + shifts[(agree - 1) / 2]) / 2;
        if shifts
            .iter()
            .map(|t| (t - delta) * (t - delta))
            .sum::<i64>()
            > 53 * 53 * agree as i64
        {
            return None;
        }
        let support = (0.025 * agree as f32).min(0.2) + if before && after { 0.15 } else { 0. };
        Some((delta, support))
    }

    fn phrase_match(&self, a: i64, b: i64) -> f32 {
        Self::word_similarity(self.audio, a, b)
    }

    pub(super) fn word_similarity(audio: &Sung, a: i64, b: i64) -> f32 {
        let frame = |time: i64| (time as f32 / super::TICK).round() as i32;
        Self::compare::<19, _>(&audio.word_features, frame(a), frame(b), 6)
    }

    pub(super) fn onset_match(&self, a: i64, b: i64) -> f32 {
        let frame = |t: i64| (t as f64 * super::RATE / 2000.).round() as i32;
        // Keep a third of the patch before the proposed start to distinguish
        // a real pickup from the sustain of the preceding word.
        Self::compare::<{ acoustic::FRAMES }, _>(
            &self.audio.acoustic,
            frame(a),
            frame(b),
            (acoustic::FRAMES / 3) as i32,
        )
    }

    // Only copy an isolated, weak attack from a stronger performance.
    // Accept proposals once, strongest first, without creating new donors.
    pub(super) fn restore(&self, times: &mut [Option<i64>], confidence: &[f32]) {
        let mut moves = Vec::new();
        let mut work = 0;
        for i in 1..times.len().saturating_sub(1) {
            let (Some(left), Some(old), Some(right)) = (times[i - 1], times[i], times[i + 1])
            else {
                continue;
            };
            if confidence[i] > 0.58 || confidence[i] <= 0. || old - left < 425 && right - old < 425
            {
                continue;
            }
            let t = self.starts[i] as usize;
            let first = self.code(i)[1] as usize;
            // Keep an independently heard separator immediately followed
            // by the correct opening letter, even in a different phrasing.
            if self.peak(t as i32)[0] > 0.5
                && self.audio.letters[t..(t + 20).min(self.audio.letters.len())]
                    .iter()
                    .any(|r| r[first] > 0.33f32.ln())
            {
                continue;
            }
            let Some(repeats) = self.groups.get(self.code(i)) else {
                continue;
            };
            let mid = repeats.partition_point(|&k| k < i);
            for &j in &repeats[mid.saturating_sub(12)..(mid + 13).min(repeats.len())] {
                if i.abs_diff(j) < 4 || confidence[j] < 0.60 {
                    continue;
                }
                let Some(other) = times[j] else {
                    continue;
                };
                let Some((shift, support)) = self.delay(i, j, times, confidence) else {
                    continue;
                };
                let at = other + shift;
                let distance = at.abs_diff(old);
                if !(350..=10000).contains(&distance) || at < left + 75 || at > right - 75 {
                    continue;
                }
                if at < old
                    && super::Onset::at(self.audio, old).lost(
                        super::Onset::at(self.audio, at),
                        self.code(i).len() - 1,
                        right - old,
                    )
                {
                    continue;
                }
                work += 1;
                if work > 512 {
                    return;
                }
                let new = self.onset_match(other, at);
                if new < 0.15 {
                    continue;
                }
                let gain = new - self.onset_match(other, old);
                let cost = 0.08 * (distance as f32 / 200.).ln_1p();
                let score = gain + confidence[j] - confidence[i] + support - cost;
                if gain > 0.05 && score > 0.8 {
                    moves.push((score, i, j, at));
                }
            }
        }
        moves.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        if moves.is_empty() {
            return;
        }
        let mut used = vec![false; times.len()];
        for (_, i, j, at) in moves {
            if used[i]
                || used[j]
                || at < times[i - 1].unwrap() + 75
                || at > times[i + 1].unwrap() - 75
            {
                continue;
            }
            times[i] = Some(at);
            used[i] = true;
            used[j] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{ms, KINDS};
    use super::*;

    #[test]
    fn a_repeated_phrase_can_fix_a_skipped_beat_but_not_erase_a_clear_pickup() {
        let lyric = crate::formats::plain(
            "river bridge meadow falling shadow\nriver bridge meadow falling shadow",
        );
        let chain = Chain::of(&lyric).unwrap();
        let mut audio = Sung {
            letters: vec![[-9.; KINDS]; 1300],
            events: vec![[-4.; 2]; 650],
            acoustic: vec![[0; 24]; 650],
            ..Default::default()
        };
        // Same voice and rhythm in both performances. The second "meadow"
        // was placed late, while its neighbors agree on the exact interval.
        let frames = [40, 90, 140, 190, 240, 360, 410, 460, 510, 560];
        for center in [140, 460] {
            for j in 0..acoustic::FRAMES {
                audio.acoustic[center - 12 + j][j % 24] = (10 + j) as i8;
            }
        }
        let mut time: Vec<_> = frames.iter().map(|&v| Some(ms(2 * v))).collect();
        let expected = time[7];
        time[7] = Some(ms(2 * 486));
        let original = time.clone();
        let mut confidence = [0.92; 10];
        confidence[7] = 0.15;
        let mut places: Vec<_> = frames
            .iter()
            .map(|&f| Place {
                from: 2 * f,
                to: 2 * f + 25,
                heard: -5.,
            })
            .collect();
        places[7].from = 972;
        places[7].to = 997;
        let evidence = Evidence::new(&chain, &audio, &[], &places);
        evidence.restore(&mut time, &confidence);
        assert_eq!(time[7], expected);
        for i in 0..time.len() {
            if i != 7 {
                assert_eq!(time[i], original[i]);
            }
        }
        let mut weak = confidence;
        weak[5] = 0.;
        weak[6] = 0.;
        let mut time = original.clone();
        evidence.restore(&mut time, &weak);
        assert_eq!(time, original);

        audio.letters[972][SPACE as usize] = -0.05;
        audio.letters[975][chain.codes[chain.words[7].at + 1] as usize] = -0.05;
        Evidence::new(&chain, &audio, &[], &places).restore(&mut time, &confidence);
        assert_eq!(time, original);
    }

    #[test]
    fn a_long_disagreement_has_more_evidence_than_an_isolated_pair() {
        let phrase = "west morning forest stream north water cloud grass hills stone mountain wind east pine river lake bird tree sun rain";
        let chain = Chain::of(&crate::formats::plain(&format!("{phrase}\n{phrase}"))).unwrap();
        // Repeat a full passage. The patches agree at the correct offset
        // in either direction, so the stronger word sequence breaks the tie.
        let mut state = 0x5173_6023u32;
        let notes: Vec<[i8; 24]> = (0..1000)
            .map(|_| {
                std::array::from_fn(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    (state >> 24) as i8
                })
            })
            .collect();
        let audio = Sung {
            letters: vec![[-9.; KINDS]; 4000],
            events: vec![[-4.; 2]; 2000],
            acoustic: notes.repeat(2),
            ..Default::default()
        };
        let times: Vec<_> = (0..40).map(|i| Some(ms(30 + i * 100))).collect();
        let mut support = [0.85; 40];
        support[20..].fill(0.5);
        let evidence = Evidence::new(&chain, &audio, &[], &[]);
        for n in [2, 7] {
            let mut slipped = times.clone();
            for t in slipped[26..26 + n].iter_mut().flatten() {
                *t += ms(44);
            }
            let mut result = slipped.clone();
            evidence.sections(&mut result, &support);
            assert_eq!(result, if n == 2 { &slipped } else { &times }.as_slice());
        }
    }

    #[test]
    fn a_slipped_group_needs_matching_audio_and_two_sides_of_the_same_section() {
        let phrase="lantern water clouds river wind pebble bridge willow cloud meadow sky earth light shadow harbor hill";
        let lyric = crate::formats::plain(&format!("{phrase}\n{phrase}"));
        let chain = Chain::of(&lyric).unwrap();
        let mut audio = Sung {
            letters: vec![[-9.; KINDS]; 3400],
            events: vec![[-4.; 2]; 1700],
            acoustic: vec![[0; 24]; 1700],
            ..Default::default()
        };
        let pos = |i: usize| 35 + 50 * i - if i % 16 == 7 { 25 } else { 0 };
        // Two separate takes, a little over eighteen seconds apart.
        for i in 0..32 {
            for j in 0..acoustic::FRAMES {
                audio.acoustic[pos(i) - 12 + j][(j + i % 16) % 24] = (25 + j) as i8;
            }
        }
        let base: Vec<_> = (0..32)
            .map(|i| Some(ms((pos(i % 16) * 2) as u32) + if i >= 16 { ms(1600) } else { 0 }))
            .collect();
        let mut support = [0.9; 32];
        support[16..].fill(0.2);
        let slip = |i: usize| {
            let mut input = base.clone();
            for t in input[i..i + 2].iter_mut().flatten() {
                *t += 535;
            }
            input
        };
        let evidence = Evidence::new(&chain, &audio, &[], &[]);
        let mut time = slip(22);
        evidence.sections(&mut time, &support);
        assert_eq!(time, base);

        let mut held = base.clone();
        held[22] = held[22].map(|t| t - 500);
        held[23] = held[23].map(|t| t + 1000);
        let mut held_copy = held.clone();
        let mut uncertain = support;
        uncertain[..16].fill(0.7);
        evidence.sections(&mut held_copy, &uncertain);
        assert_eq!(held_copy, held);
        evidence.sections(&mut held_copy, &support);
        assert_eq!(held_copy, base);

        // A missing verse can fake the same agreement on only one side.
        for i in [16, 30] {
            let mut time = slip(i);
            evidence.sections(&mut time, &support);
            assert_eq!(time, slip(i));
        }
        let mut time = slip(22);
        time[21] = None;
        let old = time.clone();
        evidence.sections(&mut time, &support);
        assert_eq!(time, old);

        let mut time = slip(22);
        evidence.sections(&mut time, &[0.4; 32]);
        assert_eq!(time, slip(22));
        audio.acoustic.fill([0; 24]);
        Evidence::new(&chain, &audio, &[], &[]).sections(&mut time, &support);
        assert_eq!(time, slip(22));
    }
}
