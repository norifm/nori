//! Recover a repeated, syncopated response from the vocal envelope. A
//! backbeat alone is not enough. Each line needs two accented syllables
//! separated by a dip in voicing, and a recurrent pattern of quieter attacks.
use super::{Beat, Sung};

#[derive(Clone, Copy)]
struct Pulse {
    rise: f32,
    accent: f32,
    strength: f32,
}

fn pulse(song: &Sung, beat: &Beat) -> Pulse {
    let k = beat.at / 2;
    let voice = |d: isize| song.events[k.saturating_add_signed(d).min(song.events.len() - 1)][0];
    let pair = |d| (voice(d) + voice(d + 1)) * 0.5;
    let rise = pair(2) - pair(-3);
    let change = pair(5) - pair(-4);
    // Relative rises are unreliable when both sides are nearly silent.
    let level: f32 = (2..=6).map(|d| 1. / (1. + (-voice(d)).exp())).sum::<f32>() * 0.2;
    let accent = (0.7 * rise + 0.3 * change).clamp(-2., 2.) * (16. * level).clamp(0.15, 1.);
    Pulse {
        rise,
        accent,
        strength: beat.strength,
    }
}

fn meter(pulses: &[Pulse]) -> Option<usize> {
    let mean = pulses.iter().map(|p| p.accent).sum::<f32>() / pulses.len() as f32;
    let correlation = |width| {
        pulses
            .iter()
            .zip(pulses.iter().skip(width))
            .map(|(a, b)| (a.accent - mean) * (b.accent - mean))
            .sum::<f32>()
    };
    let (width, score) = [6, 8, 12, 16, 24, 32]
        .into_iter()
        .filter(|&w| w * 6 <= pulses.len())
        .map(|w| {
            (
                w,
                correlation(w) + 0.6 * correlation(2 * w) + 0.4 * correlation(3 * w),
            )
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (score > 0.50 * correlation(0)).then_some(width)
}

fn anchors(pulses: &[Pulse], width: usize) -> Option<(Vec<usize>, usize)> {
    let mut best = 0.;
    let mut runner = 0.;
    let mut shape = None;
    for gap in 2..=width / 2 {
        for phase in 0..width {
            let peaks: Vec<_> = (phase..pulses.len() - gap)
                .step_by(width)
                .filter(|&i| {
                    pulses[i].accent >= 0.5
                        && pulses[i + gap].accent >= 0.5
                        && pulses[i + gap - 1].accent < 0.
                })
                .collect();
            // The vocalist can leave a second bar for a longer variation.
            for run in peaks.chunk_by(|&a, &b| b - a <= 2 * width) {
                if !(6..=18).contains(&run.len()) {
                    continue;
                }
                let score = run
                    .iter()
                    .map(|&i| (pulses[i].accent * pulses[i + gap].accent).sqrt())
                    .sum::<f32>();
                if score > best {
                    runner = best;
                    best = score;
                    shape = Some((run.to_vec(), gap));
                } else if score > runner {
                    runner = score;
                }
            }
        }
    }
    if runner > best * 0.85 {
        return None;
    }
    shape
}

fn fill(pulses: &[Pulse], i: usize) -> bool {
    let p = pulses[i];
    // A held vowel can sustain the level between two attacks. Count a
    // softer second syllable only if the voice falls immediately after it.
    p.strength >= 0.05
        && (p.accent >= 0.6 && p.accent >= pulses[i - 1].accent && p.accent >= pulses[i + 1].accent
            || p.accent >= 0.2 && pulses[i + 1].accent < 0. && pulses[i - 1].accent > 0.6)
}

fn detect(pulses: &[Pulse]) -> Option<Vec<Vec<usize>>> {
    let width = meter(pulses)?;
    let (first, gap) = anchors(pulses, width)?;
    let last = *first.last()?;
    if last + width > pulses.len() {
        return None;
    }
    let extend = last + 2 * width <= pulses.len()
        && (last + width..last + 2 * width - 2).any(|i| fill(pulses, i));
    let end = last + width * if extend { 2 } else { 1 };
    let mut edges = first;
    edges.push(end);
    let short: Vec<_> = edges
        .windows(2)
        .filter(|r| r[1] - r[0] == width)
        .map(|r| r[0])
        .collect();
    if short.len() < 4 {
        return None;
    }
    // Fit the unaccented beats across performances. Leave room for a
    // breath at the end of the bar so a pickup can't become a trailing note.
    let motif: Vec<_> = (0..width - 2)
        .filter(|&j| {
            short.iter().filter(|&&i| pulses[i + j].rise > 0.05).count() * 4 >= short.len() * 3
        })
        .collect();
    if motif.len() < 3 || !motif.contains(&0) || !motif.contains(&gap) {
        return None;
    }
    let mut rows = Vec::new();
    for span in edges.windows(2) {
        let start = span[0];
        let long = span[1] - start > width;
        let mut row: Vec<_> = motif
            .iter()
            .filter(|&&j| !long || j <= gap)
            .map(|&j| start + j)
            .collect();
        if long {
            row.extend((start + gap + 1..span[1] - 2).filter(|&i| fill(pulses, i)));
            if row.last()? < &(start + width) {
                return None;
            }
        }
        rows.push(row);
    }
    Some(rows)
}

pub(super) fn lines(song: &Sung, beats: &[Beat]) -> Option<Vec<Vec<usize>>> {
    detect(&beats.iter().map(|b| pulse(song, b)).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pulse_with_rise(rise: f32) -> Pulse {
        Pulse {
            rise,
            accent: rise,
            strength: if rise > 0. { 0.5 } else { 0.01 },
        }
    }

    #[test]
    fn infers_quiet_replies_and_a_longer_fill_before_consulting_the_text() {
        let mut pulses = vec![pulse_with_rise(-0.7); 70];
        let mut expected = Vec::new();
        for start in [1, 7, 13, 19, 31, 37, 43, 49, 55] {
            let mut row = vec![start, start + 2];
            pulses[start] = pulse_with_rise(1.);
            pulses[start + 2] = pulse_with_rise(1.3);
            if start == 19 {
                for j in [4, 7] {
                    row.push(start + j);
                    pulses[start + j] = pulse_with_rise(0.9);
                }
            } else {
                row.push(start + 3);
                pulses[start + 3] = pulse_with_rise(0.22);
            }
            expected.push(row);
        }
        // One weak syllable loses its attack in the backing.
        pulses[16] = pulse_with_rise(-0.1);
        assert_eq!(detect(&pulses), Some(expected));
        // A hole in the verse is not a two-bar variation without a fill.
        pulses[26] = pulse_with_rise(-0.7);
        assert!(detect(&pulses).is_none());
    }

    #[test]
    fn a_single_accent_per_bar_is_not_a_sung_response() {
        let mut pulses = vec![pulse_with_rise(-0.2); 112];
        for i in (0..pulses.len()).step_by(8) {
            pulses[i] = pulse_with_rise(1.1);
        }
        assert!(detect(&pulses).is_none());
    }
}
