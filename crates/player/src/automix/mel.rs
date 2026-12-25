//! The Slaney mel filters the rhythm model hears through.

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

/// Only the weights that are not zero are kept.
pub(super) struct Bank {
    filters: Vec<(usize, Vec<f32>)>,
}

impl Bank {
    pub(super) fn new(rate: f64, n_fft: usize, bins: usize) -> Self {
        let pts = points();
        let hz = |k: usize| k as f64 * rate / n_fft as f64;
        let filters = pts.windows(3).map(|p| {
            let first = (0..bins).find(|&k| hz(k) > p[0]).unwrap_or(bins);
            let weights = (first..bins).map(hz).take_while(|&f| f < p[2]).map(|f| ((f - p[0]) / (p[1] - p[0])).min((p[2] - f) / (p[2] - p[1])) as f32).collect();
            (first, weights)
        }).collect();
        Self { filters }
    }

    pub(super) fn log_mel(&self, magnitude: &[f32]) -> [f32; MELS] {
        let mut row = [0.; MELS];
        for (r, (first, weights)) in row.iter_mut().zip(&self.filters) {
            let energy: f32 = weights.iter().zip(&magnitude[*first..]).map(|(a, b)| a * b).sum();
            *r = (1.0 + 1000.0 * energy).ln();
        }
        row
    }
}
