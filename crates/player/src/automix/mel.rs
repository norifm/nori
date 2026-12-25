//! The Slaney mel filters the models hear through.

pub(super) const MELS: usize = 128;
/// The rhythm model's lowest and highest frequency, and what it multiplies the bands by before the logarithm.
pub(super) const SPAN: (f64, f64) = (30.0, 11000.0);
pub(super) const GAIN: f32 = 1000.0;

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

/// The edges and centres of `bands` triangles that overlap by half.
pub(super) fn points(bands: usize, span: (f64, f64)) -> Vec<f64> {
    let (lo, hi) = (hz_to_mel(span.0), hz_to_mel(span.1));
    (0..bands + 2).map(|i| mel_to_hz(lo + (hi - lo) * i as f64 / (bands + 1) as f64)).collect()
}

/// Only the weights that are not zero are kept.
pub(super) struct Bank<const BANDS: usize> {
    filters: Vec<(usize, Vec<f32>)>,
    gain: f32,
}

impl<const BANDS: usize> Bank<BANDS> {
    pub(super) fn new(rate: f64, n_fft: usize, bins: usize, span: (f64, f64), gain: f32) -> Self {
        let pts = points(BANDS, span);
        let hz = |k: usize| k as f64 * rate / n_fft as f64;
        let filters = pts.windows(3).map(|p| {
            let first = (0..bins).find(|&k| hz(k) > p[0]).unwrap_or(bins);
            let weights = (first..bins).map(hz).take_while(|&f| f < p[2]).map(|f| ((f - p[0]) / (p[1] - p[0])).min((p[2] - f) / (p[2] - p[1])) as f32).collect();
            (first, weights)
        }).collect();
        Self { filters, gain }
    }

    /// Each band before the logarithm.
    pub(super) fn energies(&self, magnitude: &[f32]) -> [f32; BANDS] {
        let mut row = [0.; BANDS];
        for (r, (first, weights)) in row.iter_mut().zip(&self.filters) {
            *r = self.gain * weights.iter().zip(&magnitude[*first..]).map(|(a, b)| a * b).sum::<f32>();
        }
        row
    }

    pub(super) fn log_mel(&self, magnitude: &[f32]) -> [f32; BANDS] {
        self.energies(magnitude).map(|energy| (1.0 + energy).ln())
    }
}
