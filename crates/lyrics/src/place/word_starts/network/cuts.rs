//! An independent vote for extra sung syllables. Keep accepted boundaries
//! in place, including the exact UTF-16 offsets already shown to the user.
use super::super::{groups, Chain, LyricLine, LyricWord, Sung};
use super::{add, batch, Bytes, Context, Map, Scratch, STEP};
use std::array;

const WIDTH: usize = 40;
const AUDIO: usize = 84;
const INPUT: usize = AUDIO + 7;
const FRAMES: usize = 96;
const SLOTS: usize = 5;
const DILATIONS: [usize; 4] = [1, 2, 4, 1];

struct Detector {
    embedding: [[f32; 6]; 29],
    code: Map<WIDTH>,
    read: Map<WIDTH>,
    layers: [Context<WIDTH>; 4],
    time: Map<7>,
    summary: Map<WIDTH>,
    count: Map<6>,
    spelling: Map<75>,
}

fn winner(values: &[f32]) -> (usize, f32) {
    let best = (0..values.len())
        .max_by(|&a, &b| values[a].total_cmp(&values[b]))
        .unwrap();
    let mass = values
        .iter()
        .map(|&v| (v - values[best]).exp())
        .sum::<f32>();
    (best, 1. / mass)
}

type Window = Scratch<INPUT, WIDTH>;

fn audio(sung: &Sung, at: i64, row: &mut [f32]) {
    let i = at as usize;
    if i >= sung.events.len() {
        row.fill(0.);
        return;
    }
    for (v, &x) in row[..58]
        .iter_mut()
        .zip(sung.letters[2 * i..2 * i + 2].as_flattened())
    {
        *v = (127. * (0.3 * x.clamp(-32., 0.)).exp()).round_ties_even() / 127.;
    }
    for (v, &x) in row[58..60].iter_mut().zip(&sung.events[i]) {
        *v = (16. * x).round_ties_even().clamp(-127., 127.) / 48.;
    }
    for (v, &x) in row[60..].iter_mut().zip(&sung.acoustic[i]) {
        *v = x as f32 / 32.;
    }
}

impl Detector {
    fn load() -> Self {
        let mut b = Bytes(nori_beat_model::syllable_cuts());
        assert_eq!(b.take::<4>(), b"CUT1");
        assert_eq!(u32::from_le_bytes(*b.take()) as usize, WIDTH);
        let model = Self {
            embedding: array::from_fn(|_| b.floats()),
            code: b.map(16 * 6),
            read: b.map(INPUT),
            layers: array::from_fn(|_| Context::load(&mut b)),
            time: b.map(WIDTH),
            summary: b.map(WIDTH * 3 + 2),
            count: b.map(WIDTH),
            spelling: b.map(WIDTH * 2),
        };
        assert!(b.0.is_empty());
        model
    }

    fn extra(
        &self,
        sung: &Sung,
        window: &mut Window,
        letters: &[u8],
        old: &[LyricWord],
    ) -> Option<Vec<(i64, u32)>> {
        let existing = old.len() - 1;
        let start = old.first()?.start_ms;
        let stop = old.last()?.end_ms;
        let duration = (stop - start) as f32;
        let origin = (start as f32 / STEP).round_ties_even() as i64 - 7;
        // A candidate only depends on the sum of the four filter radii.
        // Match the training limit and avoid calculating unused positions.
        let end = ((stop as f32 - 40.) / STEP).floor() as i64 - origin;
        let radius: usize = DILATIONS.iter().sum();
        let width = (1 + radius + end.max(0) as usize).min(FRAMES);
        let input = &mut window.input[..width];
        let mut inside = [false; FRAMES];
        let before = existing as f32 / 3.;
        let time = |k: usize| (origin + k as i64) as f32 * STEP;
        for (k, row) in input.iter_mut().enumerate() {
            let at = origin + k as i64;
            audio(sung, at, &mut row[..AUDIO]);
            let t = time(k);
            let left = t - start as f32;
            let right = stop as f32 - t;
            inside[k] = left >= 40. && right >= 40.;
            let prior = old[1..]
                .iter()
                .map(|p| {
                    let d = (t - p.start_ms as f32) / STEP;
                    (-0.5 * d * d).exp()
                })
                .fold(0., f32::max);
            row[AUDIO..].copy_from_slice(&[
                (left / 230.).clamp(-2., 2.),
                (right / 230.).clamp(-2., 2.),
                (left / duration).clamp(-0.5, 1.5),
                inside[k] as u8 as f32,
                prior,
                before,
                duration / 640.,
            ]);
        }
        let count = inside.iter().filter(|&&b| b).count();
        if count <= existing {
            return None;
        }
        let tokens: [_; 16] =
            array::from_fn(|i| self.embedding[letters.get(i).copied().unwrap_or(0) as usize]);
        let text = self.code.apply(tokens.as_flattened()).map(|x| x.max(0.));
        let h = &mut window.hidden[..width];
        h.fill(self.read.bias);
        batch(h, input, &self.read.rows);
        for (i, (layer, d)) in self.layers.iter().zip(DILATIONS).enumerate() {
            layer.apply(h, &mut window.next[..width], d);
            if i == 0 {
                for row in h.iter_mut() {
                    for (v, z) in row.iter_mut().zip(text) {
                        *v += z;
                    }
                }
            }
        }
        let mut features = [0f32; WIDTH * 3 + 2];
        features[..WIDTH].copy_from_slice(&text);
        for (row, &ok) in h.iter_mut().zip(&inside) {
            if ok {
                for (j, v) in row.iter_mut().enumerate() {
                    *v = v.max(0.);
                    features[WIDTH + j] += *v;
                    features[2 * WIDTH + j] = features[2 * WIDTH + j].max(*v);
                }
            }
        }
        for v in &mut features[WIDTH..2 * WIDTH] {
            *v /= count as f32;
        }
        features[3 * WIDTH] = before;
        features[3 * WIDTH + 1] = duration / 640.;
        let global = self.summary.apply(&features).map(|x| x.max(0.));
        let (n, confidence) = winner(&self.count.apply(&global)[..letters.len().min(SLOTS + 1)]);
        if n <= existing || confidence < 0.94 {
            return None;
        }
        let mut spelling = self.spelling.bias;
        add(&mut spelling, &global, &self.spelling.rows[..WIDTH]);
        add(&mut spelling, &text, &self.spelling.rows[WIDTH..]);
        let mut frame = [[0f32; 7]; FRAMES];
        for k in 0..width {
            if inside[k] {
                frame[k] = self.time.apply(&h[k]);
            }
        }
        let mut pieces = Vec::with_capacity(n);
        for j in 0..n {
            let (at, prob) = winner(&spelling[j * 15..j * 15 + letters.len() - 1]);
            if prob < 0.68 {
                return None;
            }
            let peak = (0..width)
                .filter(|&k| inside[k])
                .map(|k| frame[k][j])
                .fold(f32::NEG_INFINITY, f32::max);
            let mut probabilities = [0.; FRAMES];
            let mut total = 0.;
            for k in 0..width {
                if inside[k] {
                    probabilities[k] = (frame[k][j] - peak).exp();
                    total += probabilities[k];
                }
            }
            let center = (0..width).max_by(|&a, &b| {
                let mass = |k: usize| {
                    probabilities[k.saturating_sub(2)..(k + 3).min(width)]
                        .iter()
                        .sum::<f32>()
                };
                mass(a).total_cmp(&mass(b)).then(b.cmp(&a))
            })?;
            let mut measured = 0.;
            let mut mass = 0.;
            for k in center.saturating_sub(3)..(center + 4).min(width) {
                measured += probabilities[k] * (time(k) + frame[k][SLOTS].clamp(-0.9, 0.9) * STEP);
                mass += probabilities[k];
            }
            if mass < 0.9 * total {
                return None;
            }
            let predicted = (measured / mass).round_ties_even() as i64;
            pieces.push((
                predicted.clamp(start + 40, stop - 40),
                old[0].start + at as u32 + 1,
            ));
        }
        preserve(pieces, old)
    }
}

// Use the model only to fill gaps. A prediction must account for each
// existing split exactly once, in the same time and text order.
fn preserve(mut pieces: Vec<(i64, u32)>, old: &[LyricWord]) -> Option<Vec<(i64, u32)>> {
    let n = pieces.len();
    let mut used = [false; SLOTS];
    for part in &old[1..] {
        let k = (0..n).min_by_key(|&k| pieces[k].0.abs_diff(part.start_ms))?;
        if used[k] || pieces[k].0.abs_diff(part.start_ms) > 75 {
            return None;
        }
        used[k] = true;
        pieces[k] = (part.start_ms, part.start);
    }
    if pieces
        .windows(2)
        .any(|p| p[1].0 - p[0].0 < 40 || p[0].1 >= p[1].1)
    {
        return None;
    }
    let first = old.first()?;
    let last = old.last()?;
    let &(begin, left) = pieces.first()?;
    let &(end, right) = pieces.last()?;
    if begin < first.start_ms + 40
        || end > last.end_ms - 40
        || left <= first.start
        || right >= last.end
    {
        return None;
    }
    Some(pieces)
}

pub(in super::super) fn complete(chain: &Chain, sung: &Sung, lines: &mut [LyricLine]) {
    let mut model = None;

    for (line, words) in lines
        .iter_mut()
        .zip(chain.words.chunk_by(|a, b| a.line == b.line))
    {
        if line.words.is_empty() || groups(line).count() != words.len() {
            continue;
        }
        let mut result = Vec::new();
        let mut at = 0;
        let mut copied = 0;
        for (group, word) in groups(line).zip(words) {
            let first = at;
            at += group.len();
            let Some(letters) = chain.codes.get(word.at + 1..word.at + word.len) else {
                continue;
            };
            let start = group[0].start_ms;
            let stop = group.last().unwrap().end_ms;
            if !(95..=1950).contains(&(stop - start))
                || !(2..=16).contains(&letters.len())
                || group.len() > SLOTS
            {
                continue;
            }
            if letters
                .iter()
                .filter(|&&c| matches!(c, 2 | 6 | 10 | 16 | 22 | 26))
                .count()
                <= group.len()
            {
                continue;
            }
            // A code must stand for exactly one UTF-16 position. In
            // particular, do not split punctuation, decoration or emoji.
            let Some(raw) = line.text.get(word.from..word.to) else {
                continue;
            };
            let last = group.last().unwrap();
            if raw.encode_utf16().count() != letters.len()
                || last.end.checked_sub(group[0].start) != Some(letters.len() as u32)
                || group.windows(2).any(|p| p[0].end_ms != p[1].start_ms)
            {
                continue;
            }
            let (head, window) =
                model.get_or_insert_with(|| (Detector::load(), Window::new(FRAMES)));
            if let Some(cuts) = head.extra(sung, window, letters, group) {
                result.extend_from_slice(&line.words[copied..first]);
                copied = at;
                let mut span = group[0].clone();
                for (t, k) in cuts {
                    span.end = k;
                    span.end_ms = t;
                    result.push(span.clone());
                    span.start = k;
                    span.start_ms = t;
                }
                span.end = group.last().unwrap().end;
                span.end_ms = stop;
                result.push(span);
            }
        }
        if !result.is_empty() {
            result.extend_from_slice(&line.words[copied..]);
            line.words = result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn old() -> [LyricWord; 2] {
        [
            LyricWord {
                start: 12,
                end: 14,
                start_ms: 110,
                end_ms: 310,
            },
            LyricWord {
                start: 14,
                end: 19,
                start_ms: 310,
                end_ms: 620,
            },
        ]
    }
    #[test]
    fn keeps_an_existing_time_and_utf16_offset() {
        let x = preserve(vec![(260, 15), (510, 17)], &old());
        assert_eq!(x, Some(vec![(310, 14), (510, 17)]));
    }
    #[test]
    fn cannot_overwrite_an_unmatched_split_or_shrink_its_neighbor() {
        for spans in [
            vec![(195, 13), (520, 17)],
            vec![(305, 15), (345, 16)],
            vec![(305, 13), (415, 14)],
            vec![(305, 13), (600, 18)],
            vec![(305, 13), (500, 19)],
        ] {
            assert_eq!(preserve(spans, &old()), None);
        }
    }
}
