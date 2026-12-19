//! Reconstruct peaks between mixed samples before the first write to the sink.
//! A window starting at the output frame sees the next peak 16 frames
//! ahead. No samples are inserted or discarded, even at a tempo change.

use crate::pcm::{self, Encoding, Format};

pub(super) const TAPS: usize = 32;
const HALF: usize = TAPS / 2;
const BLOCK: usize = 128;
// Leave a little room for rounding and different reconstruction filters.
const LIMIT: f32 = 0.96;

// Sinc at a quarter and half sample with a Kaiser window (beta 9).
// Normalize each phase for unity at DC. Reverse QUARTER for phase 3.
const QUARTER: [f32; TAPS] = [
    -5.280214e-05, 0.0001768633, -0.0004404553, 0.0009326537,
    -0.001773257, 0.003116896, -0.005158776, 0.008145922,
    -0.01240225, 0.01838605, -0.02682542, 0.03906051,
    -0.05803531, 0.09195037, -0.175456, 0.8993924,
    0.2973224, -0.1222361, 0.072144, -0.04739891,
    0.03234234, -0.0222359, 0.01514151, -0.01009098,
    0.006516196, -0.004036528, 0.002371038, -0.00130061,
    0.0006512572, -0.0002863245, 0.0001018681, -2.265413e-05,
];
const MID: [f32; TAPS] = [
    -5.055266e-05, 0.0001918079, -0.0005050162, 0.001106175,
    -0.002153321, 0.003852211, -0.006463514, 0.01031599,
    -0.01583537, 0.02361036, -0.0345465, 0.05024632,
    -0.07406573, 0.1147297, -0.2044268, 0.6339942,
    0.6339942, -0.2044268, 0.1147297, -0.07406573,
    0.05024632, -0.0345465, 0.02361036, -0.01583537,
    0.01031599, -0.006463514, 0.003852211, -0.002153321,
    0.001106175, -0.0005050162, 0.0001918079, -5.055266e-05,
];

#[inline]
fn peak(w: &[f32]) -> f32 {
    let center = w[HALF - 1].abs().max(w[HALF].abs());
    // Even at full scale, taps outside the central eight contribute
    // at most 0.298. The central eight have absolute sum below 2.055.
    if center < 0.32 && w[12..20].iter().all(|v| v.abs() < 0.32) {
        return center;
    }
    let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
    for i in 0..TAPS {
        a += w[i] * QUARTER[i];
        b += w[i] * MID[i];
        c += w[i] * QUARTER[TAPS - 1 - i];
    }
    center.max(a.abs()).max(b.abs()).max(c.abs())
}

pub(super) struct PeakGuard {
    // Decay toward zero. Incrementing an f32 gain toward 1.0 can
    // stall a few ulps short and keep the solo deck on the slow path.
    reduction: f32,
    target: f32,
    hold: usize,
    release: f32,
    first: bool,
}

impl PeakGuard {
    pub(super) fn new(rate: u32) -> Self {
        Self { reduction: 0.0, target: 0.0, hold: 0, release: 1.0 - (-1.0 / (0.025 * rate as f32)).exp(), first: true }
    }

    fn step(&mut self, peak: f32) {
        if peak > LIMIT && peak * (1.0 - self.target) >= LIMIT - f32::EPSILON {
            self.target = 1.0 - LIMIT / peak;
            self.hold = TAPS;
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.target = 0.0;
        }
        // Reach the target to within 0.1% before the peak. Keep both
        // channels on the same envelope so the stereo image stays put.
        if self.target > self.reduction {
            self.reduction += (self.target - self.reduction) * 0.4;
        } else if self.reduction > 0.0 {
            self.reduction += (self.target - self.reduction) * self.release;
            if self.reduction < 1e-5 {
                self.reduction = 0.0;
            }
        }
    }

    /// Peek through short decoder fragments as well. If the last buffer
    /// ended the mix, reconstruct only what is left in the overlap.
    pub(super) fn process<'a>(&mut self, data: &mut [u8], next: impl Iterator<Item = &'a [u8]>, f: Format, mixing: bool) -> bool {
        let mut future = [0; TAPS * 2 * 4];
        let need = TAPS * f.frame_bytes();
        let mut n = 0;
        for chunk in next {
            let take = chunk.len().min(need - n);
            future[n..n + take].copy_from_slice(&chunk[..take]);
            n += take;
            if n == need {
                break;
            }
        }
        if n < need && mixing {
            return false;
        }
        let next = &future[..n];
        match f.encoding {
            Encoding::Pcm16 => self.run(data, next, f, |b| i16::from_le_bytes(b) as f32 / 32768.0),
            Encoding::Float => self.run(data, next, f, f32::from_le_bytes),
        }
        true
    }

    fn run<const N: usize>(&mut self, data: &mut [u8], next: &[u8], f: Format, load: impl Fn([u8; N]) -> f32) {
        let ch = f.channels;
        let width = f.frame_bytes();
        let mut samples = [[0.0; BLOCK + TAPS]; 2];
        let mut peaks = [0.0_f32; BLOCK];
        let mut at = 0;
        while at < data.len() / width {
            let count = BLOCK.min(data.len() / width - at);
            let audio = data[at * width..].as_chunks::<N>().0;
            let ahead = next.as_chunks::<N>().0;
            peaks[..count].fill(0.0);
            let mut first = 0.0f32;
            for (c, x) in samples[..ch].iter_mut().enumerate() {
                let n = count + TAPS;
                let here = n.min(audio.len() / ch);
                for (s, frame) in x[..here].iter_mut().zip(audio.chunks_exact(ch)) {
                    *s = load(frame[c]);
                }
                x[here..n].fill(0.0);
                for (s, frame) in x[here..n].iter_mut().zip(ahead.chunks_exact(ch)) {
                    *s = load(frame[c]);
                }
                if self.first {
                    let mut start = [0.0; TAPS + HALF];
                    start[HALF..].copy_from_slice(&x[..TAPS]);
                    for w in start.windows(TAPS) {
                        first = first.max(peak(w));
                    }
                }
                for (p, w) in peaks[..count].iter_mut().zip(x.windows(TAPS)) {
                    *p = p.max(peak(w));
                }
            }
            if self.first {
                self.step(first);
                self.reduction = self.target;
                self.first = false;
            }
            for (&p, frame) in peaks[..count].iter().zip(data[at * width..].chunks_exact_mut(width)) {
                self.step(p);
                if self.reduction > 0.0 {
                    pcm::scale(frame, f.encoding, 1.0 - self.reduction);
                }
            }
            at += count;
        }
    }

    pub(super) fn started(&self) -> bool {
        !self.first
    }

    /// The incoming deck keeps its own dynamics. Only finish the
    /// release of a peak that was inside the overlap.
    pub(super) fn release(&mut self, data: &mut [u8], f: Format) -> bool {
        for frame in data.chunks_exact_mut(f.frame_bytes()) {
            self.step(0.0);
            if self.reduction == 0.0 {
                return false;
            }
            pcm::scale(frame, f.encoding, 1.0 - self.reduction);
        }
        self.reduction > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_float_releases_to_bit_exact_audio_even_at_high_rates() {
        let f = Format { rate: 192000, channels: 1, encoding: Encoding::Float };
        let mut guard = PeakGuard::new(f.rate);
        let mut mix: Vec<_> = (0..256).flat_map(|i| (if i % 4 < 2 { 0.9f32 } else { -0.9 }).to_le_bytes()).collect();
        assert!(guard.process(&mut mix, std::iter::empty(), f, false));
        let sample = |v: &[u8], i: usize| f32::from_le_bytes(v.as_chunks::<4>().0[i]);
        assert!(sample(&mix, 128) < 0.7);
        let mut solo = 0.5f32.to_le_bytes().repeat(96000);
        assert!(!guard.release(&mut solo, f));
        assert!(sample(&solo, 0) < 0.5);
        assert_eq!(sample(&solo, 95999), 0.5);
    }
}
