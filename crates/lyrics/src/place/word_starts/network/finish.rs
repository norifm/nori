//! A word can fade out before the next attack. Only extend a release
//! supported by the recorded voice and leave all accepted onsets in place.
use super::super::{groups, Chain, LyricLine, Sung};
use super::{batch, Bytes, Context, Map, Scratch, STEP};
use std::array;

const WIDTH: usize = 16;
const FRAMES: usize = 132;
const BEFORE: usize = 20;
const MINIMUM: i64 = 75;
const SPACE: i64 = 12;
const STEPS: [usize; 6] = [1, 2, 4, 8, 2, 1];

struct Detector {
    embedding: [[f32; 4]; 29],
    code: Map<WIDTH>,
    project: Map<WIDTH>,
    layers: [Context<WIDTH>; 6],
    last: Map<5>,
}

type Window = Scratch<41, WIDTH>;

fn symbols(text: &[u8]) -> [usize; 7] {
    array::from_fn(|i| {
        if i < 3 {
            text.get(i).copied().unwrap_or(0) as usize
        } else {
            text[text.len().saturating_sub(i - 2)] as usize
        }
    })
}

fn contour(row: &mut [f32; 41], t: f32, points: [i64; 4], duration: f32, length: usize) {
    for (&at, part) in points
        .iter()
        .zip(row[22..38].as_chunks_mut::<4>().0.iter_mut())
    {
        if at >= 0 {
            let d = (t - at as f32) / 125.;
            part.copy_from_slice(&[
                d.clamp(-2., 2.),
                (-0.5 * d * d).exp(),
                (-6. * d * d).exp(),
                f32::from(d >= 0.),
            ]);
        }
    }
    row[38] = ((t - points[0] as f32) / duration).clamp(-1., 2.);
    row[39] = (duration / 650.).min(3.);
    row[40] = length as f32 / 8.;
}

fn listen(sung: &Sung, i: usize, idx: &[usize; 7], row: &mut [f32; 41]) {
    row[0] = (sung.events[i][0] * 16.)
        .round_ties_even()
        .clamp(-127., 127.)
        / 48.;
    row[1] = (sung.events[i][1] * 16.)
        .round_ties_even()
        .clamp(-127., 127.)
        / 48.;
    let score = |x: f32| (127. * (0.3 * x.clamp(-32., 0.)).exp()).round_ties_even() / 127.;
    for (r, frame) in row[2..22]
        .as_chunks_mut::<10>()
        .0
        .iter_mut()
        .zip(&sung.letters[2 * i..2 * i + 2])
    {
        r[0] = score(frame[0]);
        r[1] = score(frame[1]);
        r[2] = score(frame[2..].iter().copied().fold(f32::NEG_INFINITY, f32::max));
        for (&k, v) in idx.iter().zip(&mut r[3..]) {
            if k != 0 {
                *v = score(frame[k]);
            }
        }
    }
}

impl Detector {
    fn load() -> Self {
        let mut b = Bytes(nori_beat_model::word_releases());
        assert_eq!(b.take::<4>(), b"END1");
        assert_eq!(u32::from_le_bytes(*b.take()) as usize, WIDTH);
        let model = Self {
            embedding: array::from_fn(|_| b.floats()),
            code: b.map(28),
            project: b.map(41),
            layers: array::from_fn(|_| Context::load(&mut b)),
            last: b.map(WIDTH),
        };
        assert!(b.0.is_empty());
        model
    }

    fn extend(
        &self,
        sung: &Sung,
        window: &mut Window,
        text: &[u8],
        points: [i64; 4],
    ) -> Option<i64> {
        let [start, end, next, _] = points;
        let idx = symbols(text);
        let letters = idx.map(|k| self.embedding[k]);
        let code = self.code.apply(letters.as_flattened());
        let initial = array::from_fn(|i| code[i] + self.project.bias[i]);
        let duration = (end - start).max(30) as f32;
        // Keep the onset grid and expand the last part for a long pause.
        let width = ((next - start).min(3300) as f32 + 145.).max(2150.);
        let last = FRAMES - BEFORE - 1;
        let stretch = (width / STEP - last as f32).max(0.) / (last - 37) as f32;
        let base = (start as f32 / STEP).round_ties_even();
        let mut times = [0f32; FRAMES];
        let mut valid = [false; FRAMES];
        let last_time = (end as f32 + 1480.).min(next as f32 + 60.);
        let mut frames = FRAMES;
        for (k, row) in window.input.iter_mut().enumerate() {
            let offset = k as f32 - BEFORE as f32;
            let tick = (base + (offset + (offset - 37.).max(0.) * stretch)).round_ties_even();
            let t = tick * STEP;
            if t > last_time && frames == FRAMES {
                // A later frame can only influence the release through
                // the six temporal filters. Skip the unused tail.
                frames = (k + STEPS.iter().sum::<usize>()).min(FRAMES);
            }
            if k == frames {
                break;
            }
            times[k] = t;
            row.fill(0.);
            if tick >= 0. && (tick as usize) < sung.events.len() {
                listen(sung, tick as usize, &idx, row);
                valid[k] = t >= start as f32 - 32. && t <= last_time;
            }
            contour(row, t, points, duration, text.len());
        }
        let active = &mut window.hidden[..frames];
        active.fill(initial);
        batch(active, &window.input[..frames], &self.project.rows);
        for (layer, step) in self.layers.iter().zip(STEPS) {
            layer.apply(active, &mut window.next[..frames], step);
        }
        let mut prob = [f32::NEG_INFINITY; FRAMES];
        for (k, h) in active.iter().enumerate() {
            if valid[k] {
                let p = self.last.apply(&h.map(|x| x.max(0.)));
                prob[k] = p[1];
                times[k] += p[3].clamp(-1., 1.) * STEP;
            }
        }
        release(&prob, &times, end, next)
    }
}

fn release(scores: &[f32; FRAMES], times: &[f32; FRAMES], end: i64, next: i64) -> Option<i64> {
    let high = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if !high.is_finite() {
        return None;
    }
    let p = scores.map(|s| (s - high).exp());
    let total = p.iter().sum::<f32>();
    let mut peak = 0;
    let mut mass = 0.;
    for i in 0..FRAMES {
        let here = p[i.saturating_sub(2)..(i + 3).min(FRAMES)]
            .iter()
            .sum::<f32>();
        if here > mass {
            peak = i;
            mass = here;
        }
    }
    let from = peak.saturating_sub(3);
    let to = (peak + 4).min(FRAMES);
    let local = p[from..to].iter().sum::<f32>();
    if local < 0.60 * total {
        return None;
    }
    let best = (from..to).map(|i| p[i] * times[i]).sum::<f32>() / local;
    let rival = (0..FRAMES)
        .filter(|&i| (times[i] - best).abs() > 100.)
        .map(|i| p[i])
        .sum::<f32>();
    let limit = (best.round_ties_even() as i64).min(next - SPACE);
    (rival <= 0.4 * total && best - end as f32 <= 400. && limit - end >= MINIMUM).then_some(limit)
}

pub(in super::super) fn complete(chain: &Chain, sung: &Sung, lines: &mut [LyricLine]) {
    let mut model = None;
    let mut previous = -1;
    for (i, words) in chain.words.chunk_by(|a, b| a.line == b.line).enumerate() {
        let after = lines
            .get(i + 1)
            .and_then(|line| line.words.first())
            .map_or(-1, |w| w.start_ms);
        let Some(line) = lines.get_mut(i) else {
            break;
        };
        if line.words.is_empty() || groups(line).count() != words.len() {
            previous = -1;
            continue;
        }
        let mut at = 0;
        for word in words {
            let start = line.words[at].start_ms;
            while at + 1 < line.words.len() && line.words[at].end == line.words[at + 1].start {
                at += 1;
            }
            let last = at;
            at += 1;
            let end = line.words[last].end_ms;
            let next = line.words.get(at).map_or(after, |w| w.start_ms);
            let before = previous;
            previous = start;
            // A long hold can already cover the whole sung vowel. Use
            // this correction on short words with a clear pause only.
            if start < 0 || !(1..=600).contains(&(end - start)) || next - end < 160 {
                continue;
            }
            let Some(text) = chain.codes.get(word.at + 1..word.at + word.len) else {
                continue;
            };
            if text.is_empty() || text.len() > 16 || text.iter().any(|&v| v >= 29) {
                continue;
            }
            let (detector, window) =
                model.get_or_insert_with(|| (Detector::load(), Window::new(FRAMES)));
            if let Some(stop) = detector.extend(sung, window, text, [start, end, next, before]) {
                line.words[last].end_ms = stop;
                if at == line.words.len() {
                    line.end_ms = stop;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_an_unambiguous_release_inside_the_gap() {
        let mut scores = [f32::NEG_INFINITY; FRAMES];
        let mut times = [0.; FRAMES];
        assert_eq!(release(&scores, &times, 200, 500), None);
        scores[9] = 1.;
        times[9] = 440.;
        assert_eq!(release(&scores, &times, 200, 500), Some(440));
        assert_eq!(release(&scores, &times, 200, 400), Some(388));
        assert_eq!(release(&scores, &times, 200, 280), None);
        assert_eq!(release(&scores, &times, 470, 800), None);
        scores[21] = 1.;
        times[21] = 710.;
        assert_eq!(release(&scores, &times, 200, 900), None);
    }

    #[test]
    fn pads_the_start_and_repeats_the_first_letter_at_the_tail() {
        assert_eq!(symbols(&[5]), [5, 0, 0, 5, 5, 5, 5]);
        assert_eq!(symbols(&[2, 3, 4, 5, 6]), [2, 3, 4, 6, 5, 4, 3]);
    }
}
