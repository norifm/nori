//! Slaney mel filters shared by the embedded trackers.

pub(super) const MELS: usize = 128;
const F_MIN: f64 = 30.0;
const F_MAX: f64 = 11000.0;

fn hz_to_mel(f: f64) -> f64 {
    // Slaney mel.
    let f_sp = 200.0 / 3.0;
    if f >= 1000.0 {
        1000.0 / f_sp + (f / 1000.0).ln() / (6.4f64.ln() / 27.0)
    } else {
        f / f_sp
    }
}

fn mel_to_hz(m: f64) -> f64 {
    let f_sp = 200.0 / 3.0;
    let min_log_mel = 1000.0 / f_sp;
    if m >= min_log_mel {
        1000.0 * ((6.4f64.ln() / 27.0) * (m - min_log_mel)).exp()
    } else {
        f_sp * m
    }
}

pub(super) fn points() -> [f64; MELS + 2] {
    let (lo, hi) = (hz_to_mel(F_MIN), hz_to_mel(F_MAX));
    std::array::from_fn(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (MELS + 1) as f64))
}

/// The compact model averages adjacent bands before taking the logarithm.
/// Adding neighboring triangles gives one trapezoid, with no intermediate
/// 128-band array. Only nonzero weights are stored.
pub(super) struct Bank<const BANDS: usize> {
    filters: Vec<(usize, Vec<f32>)>,
}

impl<const BANDS: usize> Bank<BANDS> {
    pub(super) fn new(rate: f64, n_fft: usize, bins: usize) -> Self {
        let step = MELS / BANDS;
        let pts = points();
        let filters = (0..BANDS)
            .map(|band| {
                let i = band * step;
                let (lo, up, down, hi) = (pts[i], pts[i + 1], pts[i + step], pts[i + step + 1]);
                let hz = |k: usize| k as f64 * (rate / 2.0) / (n_fft / 2) as f64;
                let first = (0..bins).find(|&k| hz(k) > lo).unwrap_or(bins);
                let weights = (first..bins).map(hz).take_while(|&f| f < hi)
                    .map(|f| ((f - lo) / (up - lo)).min((hi - f) / (hi - down)).min(1.0) as f32 / step as f32)
                    .collect();
                (first, weights)
            })
            .collect();
        Self { filters }
    }

    pub(super) fn log_mel(&self, magnitude: &[f32]) -> [f32; BANDS] {
        let mut row = [0.; BANDS];
        for (r, (first, weights)) in row.iter_mut().zip(&self.filters) {
            let energy: f32 = weights.iter().zip(&magnitude[*first..]).map(|(a, b)| a * b).sum();
            *r = (1.0 + 1000.0 * energy).ln();
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooling_is_in_magnitude_before_log_compression() {
        for rate in [16_000., 22_050., 24_000.] {
            let mag: Vec<_> = (0..512).map(|k| (k * 73 % 29) as f32 / 117.0).collect();
            let full = Bank::<128>::new(rate, 1024, mag.len()).log_mel(&mag);
            let pooled = Bank::<64>::new(rate, 1024, mag.len()).log_mel(&mag);
            for (p, pair) in pooled.iter().zip(full.as_chunks::<2>().0) {
                let expected = ((pair[0].exp() + pair[1].exp()) * 0.5).ln();
                assert!((p - expected).abs() < 2e-6);
            }
        }
    }
}
