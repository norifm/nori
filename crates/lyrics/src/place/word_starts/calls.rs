//! Some long runs of short sung syllables leave every line below the
//! spelling threshold. Count attacks from the audio alone, including
//! quiet replies, rests and changes in rhythm between lines.
use super::super::{utf16_at, Chain, LyricWord, KINDS, SPACE};
use super::{ms, LyricLine, Sung, RATE};
use std::ops::Range;

mod accents;

pub(super) const VOWELS: [usize; 5] = [2, 6, 10, 16, 22];

struct Beat {
    at: usize,
    strength: f32,
}

fn grid(song: &Sung, frames: Range<usize>, sparse: bool) -> Option<Vec<Beat>> {
    let n = frames.len();
    if !(600..=8200).contains(&n) {
        return None;
    }
    let level: Vec<f32> = frames
        .clone()
        .map(|t| {
            let sep = song.letters[t.saturating_sub(3)..(t + 4).min(song.letters.len())]
                .iter()
                .map(|row| row[SPACE as usize])
                .fold(f32::NEG_INFINITY, f32::max);
            (0.1 + sep.exp()) / (1. + (-song.events[t / 2][1]).exp())
        })
        .collect();
    let autocorrelation = |d: usize| {
        level
            .iter()
            .zip(&level[d..])
            .map(|(x, y)| x * y)
            .sum::<f32>()
    };
    let (lag, peak) = (14..=85)
        .map(|d| (d, autocorrelation(d)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let minimum = if sparse { 0.30 } else { 0.50 };
    if peak < minimum * autocorrelation(0) {
        return None;
    }
    // A one-frame error in a short pulse can add up to a whole bar.
    // Maximize phase agreement over the full interval to refine the tempo.
    let response = |index: i32| {
        let period = f64::from(index) * 0.01;
        let omega = std::f64::consts::TAU / period;
        let (s, c) = omega.sin_cos();
        let (mut x, mut y) = (1., 0.);
        let (mut a, mut b) = (0., 0.);
        for &v in &level {
            a += x * f64::from(v);
            b += y * f64::from(v);
            (x, y) = (x * c - y * s, y * c + x * s);
        }
        (a.hypot(b), period, b.atan2(a) / omega)
    };
    // In a syncopated phrase, the loudest accents can be several
    // pulses apart. Test subdivisions without using the lyric count.
    let divisions = if sparse { 4 } else { 1 };
    let (amplitude, period, phase) = (1..=divisions)
        .map(|n| ((lag + n / 2) / n) as i32)
        .filter(|&p| p >= 14)
        .flat_map(|p| p * 100 - 100..=p * 100 + 100)
        .map(response)
        .max_by(|x, y| x.0.total_cmp(&y.0))?;
    if amplitude < 0.38 * f64::from(level.iter().sum::<f32>()) {
        return None;
    }
    let beats: Vec<_> = (0..=(n as f64 / period) as usize)
        .map(|k| (phase + k as f64 * period).round() as i32)
        .filter(|&t| t >= 5 && t + 12 < n as i32)
        .map(|t| t as usize)
        .collect();
    if beats.len() > 300 {
        return None;
    }
    Some(
        beats
            .into_iter()
            .map(|t| Beat {
                at: frames.start + t,
                strength: level[t - 5..=t + 5].iter().copied().fold(0., f32::max),
            })
            .collect(),
    )
}

fn layout(song: &Sung, frames: Range<usize>, sparse: bool) -> Option<Vec<Vec<usize>>> {
    let beats = grid(song, frames, sparse)?;
    let positions = if sparse {
        accents::lines(song, &beats)?
    } else {
        let weights: Vec<_> = beats
            .iter()
            .map(|b| (0.03 + b.strength).ln().min(-1.5))
            .collect();
        let indices = detect(&weights)?;
        indices
            .chunk_by(|&a, &b| b == a + 1)
            .map(|row| row.to_vec())
            .collect()
    };
    Some(
        positions
            .into_iter()
            .map(|row| row.into_iter().map(|i| beats[i].at).collect())
            .collect(),
    )
}

// Fit a two-line repeated pattern against rests. Centering cancels a steady
// backing beat. Normalization prevents extra lines or longer runs winning
// simply by including more attacks.
fn detect(weights: &[f32]) -> Option<Vec<usize>> {
    let mut best = 0.;
    let mut runner = 0.;
    let mut shape = None;
    let mut prefix = vec![0.];
    for &w in weights {
        prefix.push(prefix.last().unwrap() + w);
    }
    for width in [6usize, 8, 12, 16, 24, 32] {
        let max = 12.min(width - 2);
        let longest = 18.min(weights.len() / width);
        if longest < 6 {
            continue;
        }
        for start in 0..=weights.len() - 6 * width {
            let mut active = [[0.; 13]; 2];
            for lines in 1..=longest.min((weights.len() - start) / width) {
                let t = start + (lines - 1) * width;
                let group = &mut active[(lines - 1) % 2];
                for len in 3..=max {
                    group[len] += prefix[t + len] - prefix[t];
                }
                if lines < 6 {
                    continue;
                }
                let n = (lines * width) as f32;
                let mean = (prefix[t + width] - prefix[start]) / n;
                for a in 3..=max {
                    for b in 3..=max {
                        let count = (a * lines.div_ceil(2) + b * (lines / 2)) as f32;
                        let contrast = active[0][a] + active[1][b] - mean * count;
                        let score = contrast / (count * (1. - count / n)).sqrt();
                        if score > best {
                            runner = best;
                            best = score;
                            shape = Some((start, width, lines, [a, b]));
                        } else if score > runner {
                            runner = score;
                        }
                    }
                }
            }
        }
    }
    let (start, width, lines, counts) = shape?;
    if best < 2.5 || runner > 0.99 * best {
        return None;
    }
    let mut selected = Vec::new();
    for j in 0..lines {
        let at = start + j * width;
        let end = at + counts[j % 2];
        selected.extend(at..end);
    }
    Some(selected)
}

fn spelling(song: &Sung, frames: Range<usize>, notes: &[usize], token: &[u8]) -> bool {
    let mut avg = [0.; KINDS];
    for row in &song.letters[frames.clone()] {
        for (total, x) in avg.iter_mut().zip(row) {
            *total += x.exp();
        }
    }
    let get = |k: usize, a: usize, b: usize| {
        notes
            .iter()
            .map(|&t| {
                song.letters[t - 2 + a..t - 2 + b]
                    .iter()
                    .map(|row| row[k])
                    .fold(f32::NEG_INFINITY, f32::max)
                    .exp()
            })
            .sum::<f32>()
            / (notes.len() as f32)
    };
    let front = token[1] as usize;
    let vowel = token[2] as usize;
    let lift = |k: usize| get(k, 0, 5) / (avg[k] / frames.len() as f32 + 0.00005);
    if token.len() == 4 {
        // A doubled vowel leaves less evidence for the consonant. Estimate
        // their joint prior on long runs of this spelling pattern in training.
        // Require independent evidence for both sounds at the measured beats.
        let counts = [((5, 16), 49.), ((5, 6), 12.)];
        let rank = |c, v| {
            let count = counts.iter().find(|x| x.0 == (c, v)).map_or(0., |x| x.1);
            get(c, 0, 5) * get(v, 4, 12) * (8f32 + count).sqrt()
        };
        let proposed = rank(front, vowel);
        return !VOWELS.contains(&front)
            && VOWELS.contains(&vowel)
            && lift(front) >= 4.
            && get(front, 0, 5) >= 0.002
            && get(vowel, 4, 12) >= 0.025
            && (2..28).filter(|c| !VOWELS.contains(c)).all(|c| {
                VOWELS
                    .iter()
                    .all(|&v| (c, v) == (front, vowel) || proposed > 1.10 * rank(c, v))
            });
    }
    let proposed = lift(front);
    if VOWELS.contains(&front)
        || get(front, 0, 5) < 0.006
        || proposed < 8.
        || (2..28)
            .filter(|k| *k != front && !VOWELS.contains(k))
            .any(|k| lift(k) * 1.1 > proposed)
    {
        return false;
    }
    // Smoothed vowel counts of long runs of two-letter syllables in the
    // training set. A prior alone must never suffice to admit a spelling.
    let priors: [f32; 5] = [517., 25., 19., 82., 8.];
    let rank = |j: usize| get(VOWELS[j], 5, 12) * priors[j].sqrt();
    let Some(j) = VOWELS.iter().position(|&x| x == vowel) else {
        return false;
    };
    let strength = rank(j);
    get(vowel, 5, 12) >= 0.02 && (0..5).all(|k| k == j || strength > 1.10 * rank(k))
}

pub(super) fn restore(song: &Sung, chain: &Chain, lines: &mut [LyricLine]) {
    let code = |i: usize| {
        let w = &chain.words[i];
        &chain.codes[w.at..w.at + w.len]
    };
    let mut first = 0;
    let mut line = 0;
    let mut budget = 2;
    while first < chain.words.len() && budget > 0 {
        let token = code(first);
        let mut end = first + 1;
        while end < chain.words.len() && code(end) == token {
            end += 1;
        }
        let start = first;
        let front = line;
        for i in first + 1..end {
            line += usize::from(chain.words[i].line != chain.words[i - 1].line);
        }
        first = end;
        if end < chain.words.len() && chain.words[end].line == chain.words[end - 1].line {
            continue;
        }
        line += 1;
        let sparse = token.len() == 4 && token[2] == token[3];
        if (token.len() != 3 && !sparse)
            || line - front < 6
            || line - front > 18
            || end - start < 18
            || start > 0 && chain.words[start].line == chain.words[start - 1].line
            || lines[front..line].iter().any(|r| !r.words.is_empty())
        {
            continue;
        }
        budget -= 1;
        let lower = if front > 0 {
            lines[front - 1].end_ms
        } else {
            0
        };
        let upper = lines
            .get(line)
            .map_or(ms(song.letters.len() as u32), |r| r.start_ms);
        let frame = |t: i64| ((t as f64 * RATE / 1000.).round() as usize).min(song.letters.len());
        let frames = frame(lower)..frame(upper);
        let Some(rows) = layout(song, frames.clone(), sparse) else {
            continue;
        };
        let words = chain.words[start..end].chunk_by(|x, y| x.line == y.line);
        if rows.len() != line - front
            || rows
                .iter()
                .zip(words)
                .any(|(notes, ws)| notes.len() != ws.len())
        {
            continue;
        }
        let notes: Vec<_> = rows.into_iter().flatten().collect();
        let Some(typical) = notes.windows(2).map(|w| w[1] - w[0]).min() else {
            continue;
        };
        if notes.len() != end - start || !spelling(song, frames, &notes, token) {
            continue;
        }
        let mut offset = front;
        for (j, &t) in notes.iter().enumerate() {
            let w = &chain.words[start + j];
            if j > 0 && w.line != chain.words[start + j - 1].line {
                offset += 1;
            }
            let row = &mut lines[offset];
            let start_ms = ms(t as u32);
            let stop = ms(*notes.get(j + 1).unwrap_or(&song.letters.len()) as u32)
                .min(upper)
                .min(ms((t + typical) as u32));
            if row.words.is_empty() {
                row.start_ms = start_ms;
            }
            row.words.push(LyricWord {
                start_ms,
                end_ms: stop,
                start: utf16_at(&row.text, w.from),
                end: utf16_at(&row.text, w.to),
            });
            row.end_ms = stop;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steady_backing_without_distinct_rests_has_no_layout() {
        assert!(detect(&[-2.; 112]).is_none());
        let mut weights = [-3.3; 100];
        let mut expected = Vec::new();
        for row in 0..8 {
            let start = 2 + 12 * row;
            let end = start + [4, 6][row % 2];
            weights[start..end].fill(-1.5);
            expected.extend(start..end);
        }
        assert_eq!(detect(&weights).unwrap(), expected);
    }

    #[test]
    fn the_recording_must_supply_the_count_and_spelling() {
        let count = |j: usize| [4, 6][j % 2];
        let mut song = Sung {
            letters: vec![[-12.; KINDS]; 2000],
            events: vec![[-7.; 2]; 1000],
            acoustic: vec![[0; 24]; 1000],
            word_features: vec![[0; 192]; 500],
        };
        let mut expected = Vec::new();
        let mut letters = super::super::super::codes("la").map(usize::from);
        let consonant = letters.next().unwrap();
        let vowel = letters.next().unwrap();
        for j in 0..8 {
            for k in 0..count(j) {
                let t = 44 + 20 * (12 * j + k);
                expected.push(ms(t as u32));
                song.events[t / 2] = [4., 4.];
                song.letters[t][SPACE as usize] = -0.01;
                song.letters[t + 1][consonant] = -0.1;
                song.letters[t + 6][vowel] = -0.1;
            }
        }
        let try_text = |syllable: &str, short: bool| {
            let text = (0..8)
                .map(|j| vec![syllable; count(j) - usize::from(short && j == 3)].join(" "))
                .collect::<Vec<_>>()
                .join("\n");
            let mut lyrics = crate::formats::plain(&text);
            let chain = Chain::of(&lyrics).unwrap();
            restore(&song, &chain, &mut lyrics.lines);
            lyrics
                .lines
                .iter()
                .flat_map(|l| &l.words)
                .map(|w| w.start_ms)
                .collect::<Vec<_>>()
        };
        assert!(try_text("ma", false).is_empty());
        assert!(try_text("lo", false).is_empty());
        assert!(try_text("la", true).is_empty());
        let times = try_text("la", false);
        assert_eq!(times.len(), expected.len());
        assert!(times.iter().zip(expected).all(|(t, u)| t.abs_diff(u) <= 13));
    }
}
