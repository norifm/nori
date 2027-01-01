//! Use repeated letter patterns to recover missing lines and misplaced phrases.

use super::{evidence, voiced_end, Chain, Place, Sung, KINDS};
use std::collections::HashMap;

// Half a second spanning the attack. Center each frame and each letter so
// that similar pauses or a common change of volume cannot explain the match.
fn correlation(sung: &Sung, a: u32, b: u32) -> Option<f32> {
    const N: usize = 44;
    const LETTERS: usize = KINDS - 2;
    let window = |at: u32| {
        let start = (at as usize).checked_sub(16)?;
        sung.letters.get(start..start + N)
    };
    let mut totals = [[0.; LETTERS]; 2];
    let (mut aa, mut ab, mut bb) = (0., 0., 0.);
    for (x, y) in window(a)?.iter().zip(window(b)?) {
        let centered = |row: &[f32; KINDS]| {
            let mut letters: [f32; LETTERS] = std::array::from_fn(|i| row[i + 2].max(-8.));
            let mean = letters.iter().sum::<f32>() / LETTERS as f32;
            for v in &mut letters {
                *v -= mean;
            }
            letters
        };
        let (x, y) = (centered(x), centered(y));
        for i in 0..LETTERS {
            totals[0][i] += x[i];
            totals[1][i] += y[i];
            aa += x[i] * x[i];
            ab += x[i] * y[i];
            bb += y[i] * y[i];
        }
    }
    // Subtract the time means without storing the two windows.
    for i in 0..LETTERS {
        aa -= totals[0][i] * totals[0][i] / N as f32;
        ab -= totals[0][i] * totals[1][i] / N as f32;
        bb -= totals[1][i] * totals[1][i] / N as f32;
    }
    if aa < 1. || bb < 1. {
        return None;
    }
    Some(ab / (aa * bb).sqrt())
}

/// Each slice includes the missing or trusted line and five starts from
/// the next line. Those five starts locate the occurrence independently.
pub(super) fn restore(
    sung: &Sung,
    here: &[Place],
    reference: &[Place],
    lower: u32,
) -> Option<Vec<Place>> {
    let n = here.len() - 5;
    let mut offsets: [i64; 5] =
        std::array::from_fn(|i| i64::from(here[n + i].from) - i64::from(reference[n + i].from));
    offsets.sort_unstable();
    let center = offsets[2];
    if offsets.iter().filter(|&&d| d.abs_diff(center) <= 5).count() < 4 {
        return None;
    }
    let mut best = 0.;
    let mut chosen = None;
    'search: for shift in center - 3..=center + 3 {
        let mut score = 0.;
        for p in &reference[..n] {
            let Ok(t) = u32::try_from(i64::from(p.from) + shift) else {
                continue 'search;
            };
            let Some(similarity) = correlation(sung, p.from, t) else {
                continue 'search;
            };
            if similarity < 0.45 || lower.saturating_sub(t) > 9 || t.max(lower) + 6 > here[n].from {
                continue 'search;
            }
            score += similarity;
        }
        if score > best && score >= 0.6 * n as f32 {
            best = score;
            chosen = Some(shift);
        }
    }
    let shift = chosen?;
    let mut fixed = Vec::with_capacity(n);
    for (p, local) in reference[..n].iter().zip(here) {
        let from = u32::try_from(i64::from(p.from) + shift).ok()?.max(lower);
        let to = (from + (p.to - p.from)).min(here[n].from);
        fixed.push(Place {
            from,
            to,
            heard: local.heard,
        });
    }
    let mut limit = here[n].from;
    for word in fixed.iter_mut().rev() {
        if word.from + 6 > limit {
            return None;
        }
        // The copied rhythm locates the attack. This performance can
        // sustain the vowel longer than the reference.
        word.to = voiced_end(sung, word.to.min(limit), limit);
        limit = word.from;
    }
    Some(fixed)
}

type Line<'a> = (&'a str, usize, usize, bool);

// A slipped word can move a whole phrase across a line break. Estimate
// the relative delay from the surrounding lyrics, excluding the phrase.
fn delay(lines: &[Line], places: &[Place], i: usize, j: usize, width: usize) -> Option<i64> {
    let mut offsets = Vec::new();
    for dir in [-1, 1] {
        for step in 1..=6 {
            let delta = if dir < 0 {
                -step
            } else {
                width as isize + step - 1
            };
            // Stop where the context would include either phrase itself.
            if step as usize + width > i.abs_diff(j) {
                break;
            }
            let at = |k: usize| k.checked_add_signed(delta).and_then(|v| lines.get(v));
            let (Some(&(a, l, r, good)), Some(&(b, m, n, valid))) = (at(i), at(j)) else {
                break;
            };
            if a != b || r - l != n - m || r - l > 24 {
                break;
            }
            if !good || !valid {
                continue;
            }
            for (p, q) in places[l..r].iter().zip(&places[m..n]) {
                offsets.push(i64::from(p.from) - i64::from(q.from));
            }
        }
    }
    if offsets.len() < 8 {
        return None;
    }
    offsets.sort_unstable();
    // Find the densest 210 ms interval. One stray start should not
    // change the clock, but we need at least eight independent votes.
    let mut left = 0;
    let mut best = 0..0;
    for right in 0..offsets.len() {
        while offsets[right] - offsets[left] > 18 {
            left += 1;
        }
        if right + 1 - left > best.len() {
            best = left..right + 1;
        }
    }
    let center = offsets[best.start + best.len() / 2];
    (best.len() >= 8 && best.len() * 2 >= offsets.len() && center.abs() > 100).then_some(center)
}

// Keep starts within about 180 ms of the template and reject displacements
// over two seconds. A good match on unchanged words alone proves nothing.
const KEEP: u32 = 16;
fn agreement(
    sung: &Sung,
    reference: &[Place],
    here: &[Place],
    delay: i64,
    lower: u32,
    upper: u32,
) -> Option<f32> {
    let mut score = 0.;
    let mut moved = 0;
    let mut supported = 0;
    let mut next = lower;
    for (p, q) in reference.iter().zip(here) {
        let t = u32::try_from(i64::from(p.from) + delay).ok()?;
        let delta = t.abs_diff(q.from);
        let start = if delta < KEEP { q.from } else { t };
        if delta > 180 || start < next || start + 6 > upper {
            return None;
        }
        next = start + 6;
        let similarity = correlation(sung, p.from, t)?;
        score += similarity;
        if delta >= KEEP {
            moved += 1;
            supported += i32::from(similarity >= 0.25);
        }
    }
    (moved > 0 && supported * 2 >= moved).then_some(score / here.len() as f32)
}

pub(super) fn sections(
    chain: &Chain,
    sung: &Sung,
    lines: &[Line],
    places: &[Place],
    groups: &HashMap<&str, Vec<usize>>,
    repairs: &mut HashMap<usize, Vec<Place>>,
) {
    for (i, &(text, a, b, known)) in lines.iter().enumerate() {
        if !known || groups[text].len() < 2 || !(4..=16).contains(&(b - a)) {
            continue;
        }
        // Identical calls can match the right rhythm one beat out of phase.
        let codes = |w: &super::Word| &chain.codes[w.at..w.at + w.len];
        if chain.words[a + 1..b]
            .iter()
            .all(|w| codes(w) == codes(&chain.words[a]))
        {
            continue;
        }
        let max_width = if lines.get(i + 1).is_some_and(|l| l.0 == text && l.3) {
            2
        } else {
            1
        };
        // A repeated line can spill into its immediate repetition. Try to
        // repair it alone first, then consider both together.
        for width in 1..=max_width {
            let end = lines[i + width - 1].2;
            if lines[i..i + width]
                .iter()
                .any(|l| repairs.contains_key(&l.1))
            {
                continue;
            }
            let here = &places[a..end];
            let n = here.len();
            let lower = if i == 0 {
                0
            } else {
                repairs
                    .get(&lines[i - 1].1)
                    .and_then(|r| r.last())
                    .unwrap_or(&places[a - 1])
                    .to
            };
            let upper = repairs.get(&end).map_or_else(
                || {
                    places
                        .get(end)
                        .map_or(sung.letters.len() as u32, |p| p.from)
                },
                |r| r[0].from,
            );
            // Only borrow from a clearer performance. Require the letter
            // trajectories to match across the phrase at a single lag.
            let mut best = 0.25;
            let mut chosen = None;
            let score = evidence(&chain.words[a..end], here);
            for &k in &groups[text] {
                if k.abs_diff(a) < n {
                    continue;
                }
                let j = lines.partition_point(|l| l.1 < k);
                let Some(other) = lines.get(j + width - 1) else {
                    continue;
                };
                if other.0 != text || !other.3 || other.2 - k != n {
                    continue;
                }
                let reference = &places[k..k + n];
                if evidence(&chain.words[k..k + n], reference) < score + 0.2 {
                    continue;
                }
                let Some(center) = delay(lines, places, i, j, width) else {
                    continue;
                };
                if reference
                    .iter()
                    .zip(here)
                    .all(|(p, q)| (i64::from(p.from) + center).abs_diff(i64::from(q.from)) < 35)
                {
                    continue;
                }
                for d in center - 5..=center + 5 {
                    let Some(value) = agreement(sung, reference, here, d, lower, upper) else {
                        continue;
                    };
                    if value > best {
                        best = value;
                        chosen = Some((reference, d));
                    }
                }
            }
            let Some((reference, d)) = chosen else {
                continue;
            };
            let mut stop = upper;
            let mut fixed = here.to_vec();
            for (p, q) in reference.iter().zip(&mut fixed).rev() {
                let t = (i64::from(p.from) + d) as u32;
                if t.abs_diff(q.from) >= KEEP {
                    q.from = t;
                    q.to = t.saturating_add(p.to - p.from);
                }
                q.to = voiced_end(sung, q.to.min(stop), stop);
                stop = q.from;
            }
            for &(_, l, r, _) in &lines[i..i + width] {
                repairs.insert(l, fixed[l - a..r - a].to_vec());
            }
        }
    }
}
