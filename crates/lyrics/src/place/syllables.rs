//! Infer syllable starts from a word's letter alignment and the listener's attack peaks.
//! One 24-unit network scores expected syllables and optional pronunciation changes.
//! All times during scoring are seconds. The listener emits two letters per event frame.

use super::{fold, LyricWord, Sung, RATE};

const FPS: f64 = RATE / 2.;
const DENSE: usize = 854;
const FORMS: usize = 4 + DENSE * 4;
const FORM_SIZE: usize = 23;
const LIMIT: usize = 12;

fn number(bytes: &[u8]) -> f32 {
    f32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn weights() -> impl Fn(usize) -> f32 {
    let (dense, _) = nori_beat_model::syllables()[4..FORMS].as_chunks::<4>();
    move |index| f32::from_le_bytes(dense[index])
}

// A spelling slot supplies 19 features. Alternative pronunciations add 11
// more and set the last input to one. Both tasks use the same hidden units.
fn score(input: &[f32]) -> f32 {
    let weight = weights();
    let mut result = weight(792);
    for h in 0..24 {
        let start = h * 31;
        let bias = weight(744 + h)
            + if input.len() == 30 {
                weight(start + 30)
            } else {
                0.
            };
        let hidden = input
            .iter()
            .enumerate()
            .fold(bias, |s, (i, v)| s + v * weight(start + i));
        result += hidden.max(0.) * weight(768 + h);
    }
    result
}

fn key(row: &[u8]) -> u64 {
    u64::from_le_bytes(row[..8].try_into().unwrap())
}

fn vowel(c: u8) -> bool {
    b"aeiouy".contains(&c)
}

type Cuts = Vec<usize>;

struct Pronunciation {
    usual: Cuts,
    options: Vec<(Cuts, f64)>,
    seen: usize,
    variants: usize,
}

fn pronunciation(word: &[u8]) -> Pronunciation {
    let data = nori_beat_model::syllables();
    let count = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    let (forms, contexts) = data[FORMS..].split_at(count * FORM_SIZE);
    let id = word.iter().fold(14695981039346656037u64, |v, &b| {
        (v ^ b as u64).wrapping_mul(1099511628211)
    });
    let forms = forms.as_chunks::<FORM_SIZE>().0;
    let first = forms.partition_point(|r| key(r) < id);
    let mut known = Vec::new();
    for row in forms[first..].iter().take_while(|r| key(*r) == id) {
        let cuts: Cuts = row[11..11 + row[10] as usize]
            .iter()
            .map(|&x| x as usize)
            .collect();
        if cuts.last().is_none_or(|&x| x < word.len()) {
            known.push((cuts, u16::from_le_bytes([row[8], row[9]]) as usize));
        }
    }
    let seen = known.iter().map(|x| x.1).sum::<usize>();
    let mut nuclei: Cuts = (0..word.len())
        .filter(|&i| vowel(word[i]) && (i == 0 || !vowel(word[i - 1])))
        .collect();
    if nuclei.len() > 1
        && word.ends_with(b"e")
        && !word.ends_with(b"le")
        && nuclei.last() == Some(&(word.len() - 1))
    {
        nuclei.pop();
    }
    let default: Cuts = nuclei.iter().skip(1).take(LIMIT).map(|&i| i - 1).collect();
    let usual = known
        .iter()
        .min_by_key(|(c, n)| (std::cmp::Reverse(*n), c.len(), c))
        .map_or_else(|| default.clone(), |v| v.0.clone());

    // Back off from the four surrounding characters to shorter contexts and
    // vowel/consonant shape. Retain the twelve most likely ordered spellings.
    let contexts = contexts.as_chunks::<16>().0;
    let mut logits = vec![0.0; word.len()];
    let mut beam = vec![(Cuts::new(), 0.0f64)];
    for i in 1..word.len() {
        let around = [
            if i == 1 { b'^' } else { word[i - 2] },
            word[i - 1],
            word[i],
            *word.get(i + 1).unwrap_or(&b'$'),
        ];
        let shape = around.map(|c| {
            if vowel(c) {
                b'v'
            } else if c.is_ascii_alphabetic() {
                b'c'
            } else {
                c
            }
        });
        let mut p = 0.12;
        for (j, bytes) in [
            &shape[..],
            &around[1..3],
            &around[..3],
            &around[1..],
            &around[..],
        ]
        .iter()
        .enumerate()
        {
            let code = bytes
                .iter()
                .rev()
                .fold((j as u64) << (8 * (4 - bytes.len())), |k, &b| {
                    k * 256 + b as u64
                });
            if let Ok(index) = contexts.binary_search_by_key(&code, |r| key(r)) {
                let row = &contexts[index];
                p = (number(&row[8..]) as f64 + 4. * p) / (number(&row[12..]) as f64 + 4.);
            }
        }
        let logit = (p / (1. - p)).ln();
        logits[i] = logit;
        for k in 0..beam.len() {
            if beam[k].0.len() < LIMIT {
                let mut next = beam[k].0.clone();
                next.push(i);
                beam.push((next, beam[k].1 + logit));
            }
        }
        beam.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        beam.truncate(LIMIT);
    }
    let mut choices: Vec<_> = beam.into_iter().map(|v| v.0).collect();
    choices.extend([default.clone(), vec![]]);
    choices.extend(known.iter().map(|v| v.0.clone()));
    for i in 0..default.len() {
        let mut cuts = default.clone();
        cuts.remove(i);
        choices.push(cuts);
    }
    if default.len() < LIMIT {
        for i in 1..word.len() {
            if vowel(word[i]) && vowel(word[i - 1]) {
                let mut cuts = default.clone();
                cuts.push(i);
                cuts.sort_unstable();
                choices.push(cuts);
            }
        }
    }
    choices.sort_unstable();
    choices.dedup();
    let mut options: Vec<_> = choices
        .into_iter()
        .map(|c| {
            let raw = c.iter().map(|&i| logits[i]).sum::<f64>().exp();
            (c, raw)
        })
        .collect();
    let mass: f64 = options.iter().map(|v| v.1).sum();
    for (c, v) in &mut options {
        let n = known.iter().find(|f| f.0 == *c).map_or(0, |f| f.1);
        *v = ((n as f64 + 2. * *v / mass) / (seen + 2) as f64).ln();
    }
    options.sort_unstable_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then(a.0.len().cmp(&b.0.len()))
            .then(a.0.cmp(&b.0))
    });
    options.truncate(LIMIT);
    Pronunciation {
        usual,
        options,
        seen,
        variants: known.len(),
    }
}

struct Evidence<'a> {
    sung: &'a Sung,
    word: &'a [u8],
    path: &'a [(u32, u32)],
    start: f64,
    end: f64,
    peaks: Vec<usize>,
}

impl Evidence<'_> {
    fn features(&self, cuts: &[usize], slot: usize, k: usize) -> [f32; 19] {
        let w = self.word;
        let cut = cuts[slot];
        let left = (0..cut).rev().find(|&i| vowel(w[i])).unwrap_or(cut - 1);
        let right = (cut..w.len()).find(|&i| vowel(w[i])).unwrap_or(cut);
        let time = |i: usize| self.path[i].0 as f64 / RATE;
        let confidence = |i: usize| {
            let code = if w[i] == b'\'' {
                28
            } else {
                (w[i] - b'a' + 2) as usize
            };
            self.sung.letters[self.path[i].0 as usize][code].clamp(-8., 0.) / 8.
        };
        let t = k as f64 / FPS;
        let at = (t - self.start) / (self.end - self.start);
        let gap = (t - time(cut)) * 10.;
        let delay = (time(right) - t) * 10.;
        let e = &self.sung.events;
        let [voice, onset] = e[k];
        let prominence = onset - e[k.saturating_sub(3)][1].max(e[(k + 3).min(e.len() - 1)][1]);
        [
            onset / 4.,
            voice / 4.,
            prominence / 4.,
            e[k.saturating_sub(2)][1] / 4.,
            at as f32,
            (at - cut as f64 / w.len() as f64).abs() as f32,
            (at - (slot + 1) as f64 / (cuts.len() + 1) as f64).abs() as f32,
            ((t - self.start) * 5.) as f32,
            ((self.end - t) * 5.) as f32,
            gap as f32,
            gap.abs() as f32,
            delay as f32,
            delay.abs() as f32,
            ((t - time(left)) * 10.) as f32,
            confidence(cut),
            confidence(left),
            confidence(right),
            vowel(w[cut]) as u8 as f32,
            (w[cut - 1] == w[cut]) as u8 as f32,
        ]
        .map(|v| v.clamp(-2., 2.))
    }

    // Either a spelling slot or an acoustic peak may be skipped. Ties abstain.
    fn assign(&self, cuts: &[usize]) -> Vec<(usize, usize)> {
        let mut best = [[0f64; 17]; 13];
        let mut take = [[0i8; 17]; 13];
        for i in 1..=cuts.len() {
            for j in 1..=self.peaks.len() {
                let k = self.peaks[j - 1];
                let value = best[i - 1][j - 1] + score(&self.features(cuts, i - 1, k)) as f64;
                best[i][j] = best[i - 1][j];
                if best[i][j - 1] > best[i][j] {
                    best[i][j] = best[i][j - 1];
                    take[i][j] = -1;
                }
                if value > best[i][j] {
                    best[i][j] = value;
                    take[i][j] = 1;
                }
            }
        }
        let (mut i, mut j) = (cuts.len(), self.peaks.len());
        let mut calls = Vec::new();
        while i > 0 && j > 0 {
            match take[i][j] {
                1 => {
                    calls.push((cuts[i - 1], self.peaks[j - 1]));
                    i -= 1;
                    j -= 1;
                }
                -1 => j -= 1,
                _ => i -= 1,
            }
        }
        calls.reverse();
        calls
    }

    fn extend(&self, prior: &Pronunciation, calls: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
        let n = calls.len();
        let old = prior
            .options
            .iter()
            .find(|v| v.0.len() == n)
            .map_or(-12., |v| v.1);
        let eligible: Vec<_> = self
            .peaks
            .iter()
            .copied()
            .filter(|k| calls.iter().all(|&(_, p)| k.abs_diff(p) >= 2))
            .collect();
        let mut winner = None;
        let mut top = f32::NEG_INFINITY;
        for &k in &eligible {
            let pos = calls.partition_point(|&(_, p)| p < k);
            let mut path: Vec<_> = calls.iter().map(|&(_, p)| p).collect();
            path.insert(pos, k);
            let mut best = f64::NEG_INFINITY;
            let mut selected = None;
            for (cuts, lp) in &prior.options {
                if cuts.len() != path.len() {
                    continue;
                }
                let mut sum = 0f32;
                let mut minimum = f32::INFINITY;
                let mut extra = 0.;
                for (i, &p) in path.iter().enumerate() {
                    let s = score(&self.features(cuts, i, p));
                    sum += s;
                    minimum = minimum.min(s);
                    if i == pos {
                        extra = s;
                    }
                }
                if sum as f64 + lp > best {
                    best = sum as f64 + lp;
                    selected = Some((cuts, *lp, extra, minimum, sum));
                }
            }
            if let Some((cuts, lp, extra, minimum, sum)) = selected {
                let mut x = [0.; 30];
                x[..19].copy_from_slice(&self.features(cuts, pos, k));
                x[19..].copy_from_slice(
                    &[
                        extra / 4.,
                        minimum / 4.,
                        sum / path.len() as f32 / 4.,
                        lp as f32 / 4.,
                        (lp - old) as f32 / 4.,
                        (prior.seen as f32).ln_1p() / 4.,
                        (prior.variants > 1) as u8 as f32,
                        n as f32 / 4.,
                        self.word.len() as f32 / 8.,
                        eligible.len() as f32 / 4.,
                        (lp == prior.options[0].1) as u8 as f32,
                    ]
                    .map(|v| v.clamp(-4., 4.)),
                );
                let rank = score(&x);
                if rank >= 0. && rank > top {
                    top = rank;
                    winner = Some(cuts.iter().copied().zip(path).collect());
                }
            }
        }
        winner.unwrap_or(calls)
    }
}

fn adjusted(sung: &Sung, k: usize) -> i64 {
    let weight = weights();
    let mut offset = weight(853) + weight(849 + k % 4);
    for j in 0..7 {
        let row = sung.events[(k + j).saturating_sub(3).min(sung.events.len() - 1)];
        offset += row[0] * weight(793 + 2 * j) + row[1] * weight(794 + 2 * j);
    }
    for j in 0..14 {
        let row = &sung.letters[(2 * k + j).saturating_sub(6).min(sung.letters.len() - 1)];
        offset += row[0].exp() * weight(807 + j)
            + row[1].exp() * weight(821 + j)
            + row[2..]
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max)
                .exp()
                * weight(835 + j);
    }
    ((k as f64 + offset.clamp(-1., 1.) as f64) * 1000. / FPS).round() as i64
}

pub(super) fn fragments(
    out: &mut Vec<LyricWord>,
    sung: &Sung,
    text: &str,
    path: &[(u32, u32)],
    mut span: LyricWord,
) {
    if !(2..=64).contains(&path.len()) || span.end_ms - span.start_ms < 80 || sung.events.len() < 3
    {
        out.push(span);
        return;
    }
    let start = span.start_ms as f64 / 1000.;
    let end = span.end_ms as f64 / 1000.;
    let events = &sung.events;
    let onset = |k: usize| events[k][1];
    let lo = (((start + 0.04) * FPS).ceil() as usize).max(1);
    let hi = (((end - 0.04) * FPS) as usize + 1).min(events.len() - 1);
    let mut peaks: Vec<_> = (lo..hi)
        .filter(|&k| onset(k) > onset(k - 1) && onset(k) >= onset(k + 1) && onset(k) >= -2.944439)
        .collect();
    if peaks.is_empty() {
        out.push(span);
        return;
    }
    if peaks.len() > 16 {
        peaks.sort_by(|&a, &b| onset(b).total_cmp(&onset(a)));
        peaks.truncate(16);
        peaks.sort_unstable();
    }
    let mut word = Vec::with_capacity(path.len());
    let mut offsets = Vec::with_capacity(path.len());
    let mut at = span.start;
    for c in text.chars() {
        match fold(c) {
            'a'..='z' => word.push(fold(c) as u8),
            '\'' | '’' => word.push(b'\''),
            _ if c.is_alphanumeric() => {
                out.push(span);
                return;
            }
            _ => {
                at += c.len_utf16() as u32;
                continue;
            }
        }
        offsets.push(at);
        at += c.len_utf16() as u32;
    }
    if word.len() != path.len() {
        out.push(span);
        return;
    }
    let ev = Evidence {
        sung,
        word: &word,
        path,
        start,
        end,
        peaks,
    };
    let prior = pronunciation(&word);
    let calls = ev.extend(&prior, ev.assign(&prior.usual));
    let times: Vec<_> = calls.iter().map(|&(_, k)| adjusted(sung, k)).collect();
    let safe = times.first().is_none_or(|t| *t >= span.start_ms + 40)
        && times.last().is_none_or(|t| *t <= span.end_ms - 40)
        && times.windows(2).all(|p| p[1] - p[0] >= 40);
    for ((cut, k), time) in calls.into_iter().zip(times) {
        let end_ms = if safe { time } else { super::ms(2 * k as u32) };
        let end = offsets[cut];
        out.push(LyricWord {
            end_ms,
            end,
            ..span
        });
        span.start = end;
        span.start_ms = end_ms;
    }
    out.push(span);
}
