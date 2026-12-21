//! The tempo curve and bar count need up to a minute at each end. Use
//! the longer Nori estimate throughout and also consult Beat This! on the
//! 30 seconds closest to the transition. Both reuse one spectrogram.

use super::{network::TimeKeys, BeatThis, Tracked, BORDER, FPS, MELS, WINDOW};
use crate::automix::{beats::MixEnd, detection};
use std::ops::Range;

// Hops at 22,050 Hz. Training takes the nearest frame from the
// 50 Hz spectrogram on the compact network's 512-sample clock.
const SOURCE: usize = 441;
const TARGET: usize = 512;

fn input(mel: &[[f32; MELS]]) -> Vec<[u8; MELS / 2]> {
    (0..mel.len())
        .map_while(|i| mel.get((i * TARGET + SOURCE / 2) / SOURCE))
        .map(|row| {
            std::array::from_fn(|b| {
                // Pool magnitudes before compressing them, as in the first pass.
                let a = row[2 * b].exp();
                let b = row[2 * b + 1].exp();
                ((0.5 * (a + b)).ln() * 24.).round() as u8
            })
        })
        .collect()
}

fn coverage(n: usize, end: MixEnd, shared: bool) -> Range<usize> {
    // When both ends share a cut, cover both with the same pair of reads.
    // Avoid a second run for a trailing fraction of a second.
    if shared && n > WINDOW + FPS as usize {
        return 0..n;
    }
    match end {
        MixEnd::Intro => 0..n.min(WINDOW),
        MixEnd::Outro => n.saturating_sub(WINDOW)..n,
    }
}

fn weight(cut: &Range<usize>, i: usize, n: usize) -> f32 {
    if !cut.contains(&i) {
        return 0.;
    }
    // Fade out the shorter window's vote over its final second. There
    // is no change in evidence at a real song boundary.
    let first = if cut.start == 0 { 1. } else { (i - cut.start) as f32 / FPS as f32 };
    let last = if cut.end == n { 1. } else { (cut.end - i - 1) as f32 / FPS as f32 };
    0.5 * first.min(last).min(1.)
}

fn probability(logit: f32) -> f32 {
    1. / (1. + (-logit).exp())
}

impl BeatThis {
    pub(super) fn estimate(&self, mel: &[[f32; MELS]], end: MixEnd, whole: bool, both: bool) -> Tracked {
        let n = mel.len();
        if n == 0 {
            return Tracked::default();
        }
        // Release one network's scratch buffers before running the other.
        let long = detection::rhythm(&input(mel));
        let cut = coverage(n, end, both && whole);
        let (beat, bar) = self.read(&mel[cut.clone()], TimeKeys::Multiscale);
        let mut scores = Vec::with_capacity(n);
        for i in 0..n {
            if !whole && match end {
                MixEnd::Intro => i + BORDER >= n,
                MixEnd::Outro => i < BORDER,
            } {
                scores.push([0., 0.]);
                continue;
            }
            // Interpolate logits in time, then combine probabilities. The
            // two models have different logit scales.
            let t = (i * SOURCE) as f64 / TARGET as f64;
            let a = (t as usize).min(long.len() - 1);
            let b = (a + 1).min(long.len() - 1);
            let w = weight(&cut, i, n);
            scores.push(std::array::from_fn(|k| {
                let left = long[a][k + 1];
                let p = probability(left + (long[b][k + 1] - left) * t.fract() as f32);
                if w == 0. {
                    return p;
                }
                let at = i - cut.start;
                let local = if k == 0 { beat[at] } else { bar[at] };
                p + w * (probability(local) - p)
            }));
        }
        if let Some((beats, downbeats)) = detection::second_pass(&scores, FPS) {
            Tracked { beats, downbeats }
        } else {
            // A short clip or a sparse passage may not establish a meter.
            let (beat, bar): (Vec<_>, Vec<_>) = scores.into_iter().map(|[a, b]| (a - 0.5, b - 0.5)).unzip();
            Tracked::from_peaks(&beat, &bar)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_the_512_clock_without_a_trailing_frame() {
        let mut mel = [[0.; MELS]; 513];
        for (i, row) in mel.iter_mut().enumerate() {
            row.fill((i % 173) as f32 / 24.);
        }
        for n in 0..=mel.len() {
            let actual = input(&mel[..n]);
            for (i, row) in actual.iter().enumerate() {
                let t = (i as f64 * 512. / 441.).round() as usize;
                assert_eq!(row[0], (t % 173) as u8);
            }
            assert!((actual.len() as f64 * 512. / 441.).round() as usize >= n);
        }
    }

    #[test]
    fn the_near_window_ends_gradually_without_a_repeated_read() {
        let n = WINDOW * 2;
        let intro = coverage(n, MixEnd::Intro, false);
        let outro = coverage(n, MixEnd::Outro, false);
        assert_eq!(intro, 0..WINDOW);
        assert_eq!(outro, WINDOW..n);
        for i in 0..n {
            assert_eq!(weight(&intro, i, n), weight(&outro, n - 1 - i, n));
        }
        assert_eq!(weight(&intro, 0, n), 0.5);
        assert_eq!(weight(&intro, WINDOW - 26, n), 0.25);
        assert_eq!(weight(&intro, WINDOW - 1, n), 0.);
        assert_eq!(weight(&intro, WINDOW, n), 0.);
        assert_eq!(coverage(WINDOW + 1, MixEnd::Intro, true), 0..WINDOW);
        assert_eq!(coverage(n, MixEnd::Intro, true), 0..n);
    }
}
