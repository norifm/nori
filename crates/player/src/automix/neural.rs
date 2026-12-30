//! The optional end reader. Nori's own rhythm model follows the beats and bars of the
//! minute at either end of a song, where a mix may happen.

mod counting;
mod letters;
mod network;
mod rhythm;
mod weights;

pub use letters::{LetterListener, LetterModel};

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use super::{beats::MixEnd, tempo};

use super::mel::{Bank, GAIN, MELS, SPAN};

pub(crate) const FPS: f64 = 50.0;
/// A frame of the spectrum the model hears, one of [`FPS`] a second.
pub(super) type Bands = [f32; MELS];
/// The most frames the model reads at once: 30 s.
pub const WINDOW: usize = 1500;
/// Frames at each edge of a window that another window answers for, where the song goes on.
pub(crate) const BORDER: usize = 50;
/// The most frames read of one end: what two windows cover.
const READ_FRAMES: usize = 2 * WINDOW - 2 * BORDER;
const MODEL_RATE: f64 = 22050.0;
/// torchaudio's `MelSpectrogram` with the settings the model was trained on; FFT length and hop scale with the rate (near 22 kHz)
/// so frames stay 46 ms long, 50 a second.
pub struct LogMel {
    n_fft: usize,
    hop: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    filters: Bank<MELS>,
    norm: f32,
}

impl LogMel {
    pub fn new(rate: f64) -> Self {
        let n_fft = (1024.0 * rate / MODEL_RATE).round() as usize;
        let hop = (rate / FPS).round() as usize;
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n_fft);
        // Periodic Hann, as torch.hann_window.
        let window = (0..n_fft).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n_fft as f64).cos()) as f32).collect();
        let bins = n_fft / 2 + 1;
        let filters = Bank::new(rate, n_fft, bins, SPAN, GAIN);
        LogMel { n_fft, hop, fft, window, filters, norm: 1.0 / (n_fft as f32).sqrt() }
    }

    /// Frames of mono `x`, centred as torch.stft(center=True): frame `k` at sample `k * hop`, ends mirrored.
    pub fn frames(&self, x: &[f32]) -> Vec<[f32; MELS]> {
        self.grouped(x.as_chunks::<1>().0)
    }

    fn grouped<const N: usize>(&self, x: &[[f32; N]]) -> Vec<[f32; MELS]> {
        let sample = |c: &[f32; N]| if N == 1 { c[0] } else { c.iter().sum::<f32>() / N as f32 };
        let pad = self.n_fft / 2;
        if x.len() <= pad + 1 {
            return Vec::new();
        }
        let at = |i: isize| -> f32 {
            let n = x.len() as isize;
            let j = if i < 0 { -i } else if i >= n { 2 * (n - 1) - i } else { i };
            sample(&x[j.clamp(0, n - 1) as usize])
        };
        let count = x.len() / self.hop + 1;
        let mut buf = vec![Complex32::default(); self.n_fft];
        let mut scratch = vec![Complex32::default(); self.fft.get_inplace_scratch_len()];
        let mut mag = vec![0f32; self.n_fft / 2 + 1];
        let mut out = Vec::with_capacity(count);
        for k in 0..count {
            let start = (k * self.hop) as isize - pad as isize;
            // Only edge frames need reflection. The common path is one contiguous window.
            if start >= 0 && start as usize + self.n_fft <= x.len() {
                let frame = &x[start as usize..][..self.n_fft];
                for ((b, w), v) in buf.iter_mut().zip(&self.window).zip(frame) {
                    *b = Complex32::new(sample(v) * w, 0.);
                }
            } else {
                for (i, (b, w)) in buf.iter_mut().zip(&self.window).enumerate() {
                    *b = Complex32::new(at(start + i as isize) * w, 0.0);
                }
            }
            self.fft.process_with_scratch(&mut buf, &mut scratch);
            for (m, b) in mag.iter_mut().zip(&buf) {
                *m = b.norm_sqr().sqrt() * self.norm;
            }
            out.push(self.filters.log_mel(&mag));
        }
        out
    }

    /// Only frame centers inside the playable samples belong to the cut.
    /// The centered transform can add a frame at EOF. At exactly 30 s
    /// that frame alone costs a second run. At 60 s it also makes the
    /// two ends look like different cuts.
    fn tracking_frames(&self, x: &[f32]) -> Vec<[f32; MELS]> {
        let mut frames = self.frames(x);
        frames.truncate(x.len().div_ceil(self.hop));
        frames
    }
}

/// The streaming reader already averages samples down to about 22 kHz.
/// Use its buffer directly and release any temporary one before inference.
pub(super) fn spectrum(x: &[f32], rate: u32) -> Vec<[f32; MELS]> {
    let k = ((rate as f64 / MODEL_RATE).round() as usize).max(1);
    let mel = LogMel::new(rate as f64 / k as f64);
    if k == 1 {
        return mel.tracking_frames(x);
    }
    // Average each group as it enters the window to avoid a mono copy of the cut.
    let mut frames = match k {
        2 => mel.grouped(x.as_chunks::<2>().0),
        4 => mel.grouped(x.as_chunks::<4>().0),
        _ => {
            let mono: Vec<f32> = x.chunks_exact(k).map(|c| c.iter().sum::<f32>() / k as f32).collect();
            mel.frames(&mono)
        }
    };
    frames.truncate((x.len() / k).div_ceil(mel.hop));
    frames
}

/// The rhythm model. Its weights stay packed in the executable.
pub struct RhythmModel(Box<network::Network>);

/// Beats and downbeats of one window, seconds from the window's first frame.
#[derive(Debug, Default, Clone)]
pub struct Tracked {
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    /// How surely a new part of the song begins if a bar does, 0..1, at each frame from the song's start or, for an
    /// ending, from where it was read. None beside a cut.
    pub parts: Vec<Option<f32>>,
    /// How surely someone sings, at the same frames; empty from a model that does not say.
    pub voice: Vec<Option<f32>>,
    /// How far the drums, the bass, the instruments and the singers are under the whole song, half dB, at every second of
    /// the same frames; empty from a model that does not say.
    pub shares: Vec<[u8; 4]>,
}

/// Frames with a positive logit that are the maximum of the 7 around them; adjacent ties merge at their mean.
fn peaks(logits: &[f32]) -> Vec<f64> {
    let n = logits.len();
    let mut frames: Vec<usize> = (0..n)
        .filter(|&i| {
            let (a, b) = (i.saturating_sub(3), (i + 4).min(n));
            logits[i] > 0.0 && logits[a..b].iter().all(|v| *v <= logits[i])
        })
        .collect();
    let mut out = Vec::new();
    while !frames.is_empty() {
        let mut run = 1;
        while run < frames.len() && frames[run] - frames[run - 1] <= 1 {
            run += 1;
        }
        out.push(frames[..run].iter().sum::<usize>() as f64 / run as f64 / FPS);
        frames.drain(..run);
    }
    out
}

impl RhythmModel {
    pub fn bundled() -> Self {
        Self(Box::new(network::Network::load()))
    }
}

impl Tracked {
    fn from_peaks(beat: &[f32], down: &[f32]) -> Self {
        let beats = peaks(beat);
        let mut downbeats: Vec<f64> = peaks(down)
            .iter()
            .filter_map(|d| beats.iter().copied().min_by(|a, b| (a - d).abs().total_cmp(&(b - d).abs())))
            .collect();
        downbeats.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        Tracked { beats, downbeats, parts: Vec::new(), voice: Vec::new(), shares: Vec::new() }
    }
}

impl RhythmModel {
    /// Beats and downbeats of one end of a song (`x` mono at `rate`), seconds from its first sample: the first
    /// `READ_FRAMES` frames of an intro or the last of an outro; the cut edge counts as the song's edge.
    pub fn track_window(&self, x: &[f32], rate: u32, intro: bool) -> Tracked {
        if rate < FPS as u32 {
            return Tracked::default();
        }
        self.track_end(&spectrum(x, rate), if intro { MixEnd::Intro } else { MixEnd::Outro }).0
    }

    /// Only a window with both borders intact can also serve the opposite end.
    pub(super) fn track_end(&self, mel: &[Bands], end: MixEnd) -> (Tracked, bool) {
        if mel.is_empty() {
            return (Tracked::default(), false);
        }
        let n = mel.len();
        let from = if end == MixEnd::Intro { 0 } else { n.saturating_sub(READ_FRAMES) };
        let whole = n <= READ_FRAMES;
        let mut t = self.estimate(&mel[from..(from + READ_FRAMES).min(n)], end, whole);
        let shift = from as f64 / FPS;
        t.beats.iter_mut().chain(t.downbeats.iter_mut()).for_each(|v| *v += shift);
        (t, whole)
    }
}

/// A constant grid through tracked beats, as AutoMix stores one.
#[derive(Debug, Default, Clone, Copy)]
pub struct NeuralGrid {
    pub bpm: f64,
    pub offset_s: f64,
    pub stability: f32,
    pub confidence: f32,
    pub downbeat_phase: i32,
    pub beats_per_bar: i32,
    /// A second bar start the downbeats point at almost as often (the model marks every other beat where only
    /// drums play).
    pub other_phase: Option<i32>,
    /// A beat mid-window, seconds, where two grids are compared.
    pub anchor_s: f64,
    /// Where it holds, seconds, when only over a run of the window.
    pub span_s: Option<(f64, f64)>,
}

/// The grid through beats and downbeats: metre from the usual downbeat gap (3 or 4), phase by vote, `other_phase`
/// when the runner-up has over half the votes. When one grid does not hold over the whole window, the grid of its
/// longest steady run (the later one for an ending, `late`) when `heard` finds its beats in the music. `None` for
/// fewer than 8 beats.
pub fn grid(tracked: &Tracked, late: bool, heard: impl Fn(&NeuralGrid) -> bool) -> Option<NeuralGrid> {
    let whole = grid_of(&tracked.beats, &tracked.downbeats)?;
    if whole.stability >= super::plan::MIN_STABILITY {
        return Some(whole);
    }
    let period = 60.0 / whole.bpm;
    let run = tempo::clean_run(&tracked.beats, period, late).and_then(|(a, b)| {
        let beats = &tracked.beats[a..b];
        let (from, to) = (beats[0] - 0.5 * period, beats[beats.len() - 1] + 0.5 * period);
        let downbeats: Vec<f64> = tracked.downbeats.iter().copied().filter(|d| (from..=to).contains(d)).collect();
        grid_of(beats, &downbeats).map(|g| NeuralGrid { span_s: Some((beats[0], beats[beats.len() - 1])), ..g })
    });
    Some(run.filter(|r| r.stability > whole.stability && heard(r)).unwrap_or(whole))
}

fn grid_of(beats: &[f64], downbeats: &[f64]) -> Option<NeuralGrid> {
    if beats.len() < 8 {
        return None;
    }
    let mut ibi: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    ibi.sort_unstable_by(|a, b| a.total_cmp(b));
    let median = ibi[ibi.len() / 2];
    let (a, period, rms) = tempo::fit_grid(beats, median);
    if period.is_nan() || period <= 0.0 {
        return None;
    }
    let offset = a.rem_euclid(period);
    let index = |t: f64| ((t - offset) / period).round() as i64;
    let mut gaps: Vec<i64> = downbeats.windows(2).map(|w| index(w[1]) - index(w[0])).filter(|g| *g > 0).collect();
    gaps.sort_unstable();
    let meter = gaps.get(gaps.len() / 2).copied().filter(|g| *g == 3).unwrap_or(4);
    let mut votes = [0usize; 4];
    for d in downbeats {
        votes[index(*d).rem_euclid(meter) as usize] += 1;
    }
    // Most votes first; a tie goes to the earlier phase.
    let mut order: Vec<usize> = (0..meter as usize).collect();
    order.sort_by_key(|p| std::cmp::Reverse(votes[*p]));
    let phase = order[0];
    let other = order.get(1).copied().filter(|p| votes[*p] > 0 && 2 * votes[*p] > votes[phase]);
    // Share of beat gaps within 15 % of the median.
    let regular = ibi.iter().filter(|g| (*g / median - 1.0).abs() < 0.15).count() as f64 / ibi.len() as f64;
    Some(NeuralGrid {
        bpm: 60.0 / period,
        offset_s: offset,
        stability: tempo::stability(beats, period, rms),
        confidence: ((regular - 0.5) / 0.4).clamp(0.0, 1.0) as f32,
        downbeat_phase: phase as i32,
        beats_per_bar: meter as i32,
        other_phase: other.map(|p| p as i32),
        anchor_s: beats[beats.len() / 2],
        span_s: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1 kHz tone lights the mel band around 1 kHz and no band far from it; silence is log(1) = 0.
    #[test]
    fn log_mel_puts_tone_in_its_band() {
        let rate = 22050.0;
        let tone: Vec<f32> = (0..22050).map(|i| (0.5 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / rate).sin()) as f32).collect();
        let mel = LogMel::new(rate);
        let frames = mel.frames(&tone);
        assert_eq!(frames.len(), 22050 / 441 + 1);
        let mid = frames[frames.len() / 2];
        let top = (0..MELS).max_by(|a, b| mid[*a].total_cmp(&mid[*b])).unwrap();
        let centre = |m: usize| super::super::mel::points(MELS, SPAN)[m + 1];
        assert!((centre(top) / 1000.0 - 1.0).abs() < 0.05, "loudest band centred at {} Hz", centre(top));
        assert!(mid[10] < 0.1 * mid[top], "a band far below stays quiet");
        assert!(mel.frames(&vec![0.0; 22050]).iter().all(|f| f.iter().all(|v| *v == 0.0)));
        assert_eq!(LogMel::new(24000.0).frames(&vec![0.0; 24000]).len(), 51);
    }

    #[test]
    fn bundled_model_hears_beats_and_bars_in_a_drum_pattern() {
        // Two-frame bass pulses at 120 BPM. Alternate a snare and accent every fourth pulse.
        let mut mel = vec![[0.; MELS]; WINDOW + 700];
        for frame in (0..mel.len()).step_by(25) {
            let end = mel.len().min(frame + 2);
            for row in &mut mel[frame..end] {
                row[..16].fill(6.);
                if frame % 50 == 25 {
                    row[50..104].fill(4.);
                }
                if frame % 100 == 0 {
                    row[104..].fill(5.);
                }
            }
        }
        let t = RhythmModel::bundled().estimate(&mel, MixEnd::Intro, true);
        // As read: a stretch it counts in halves is joined.
        let bars = super::super::beats::whole_bars(&t.beats, t.downbeats);
        let near = |times: &[f64], frame: usize| times.iter().any(|t| (t * FPS - frame as f64).abs() < 1.5);
        for frame in (100..mel.len() - 25).step_by(25) {
            assert!(near(&t.beats, frame), "no beat at frame {frame}: {:?}", t.beats);
            assert_eq!(near(&bars, frame), frame % 100 == 0, "bar start at frame {frame}");
        }
    }

    #[test]
    fn grouped_samples_keep_the_same_centers_and_reflected_ends() {
        for rate in [44_100, 48_000, 66_150, 88_200, 96_000] {
            let k = (rate as f64 / MODEL_RATE).round() as usize;
            let x: Vec<f32> = (0..rate / 10 + k as u32 - 1).map(|i| (i as f32 * 0.07).cos()).collect();
            let mono: Vec<f32> = x.chunks_exact(k).map(|c| c.iter().sum::<f32>() / k as f32).collect();
            let mut expected = LogMel::new(rate as f64 / k as f64).frames(&mono);
            expected.truncate(5);
            assert_eq!(spectrum(&x, rate), expected);
        }
    }

    #[test]
    fn a_whole_read_is_two_runs_of_the_model() {
        let mel = LogMel::new(MODEL_RATE);
        let samples = vec![0.; crate::automix::beats::READ_MS as usize * MODEL_RATE as usize / 1000];
        // The centered transform adds a frame at EOF that no sample belongs to.
        assert_eq!(mel.frames(&samples).len(), READ_FRAMES + 1);
        assert_eq!(mel.tracking_frames(&samples).len(), READ_FRAMES);
    }

    #[test]
    fn peaks_and_grid() {
        let mut l = vec![-5.0f32; 200];
        for (i, v) in [(20, 3.0), (21, 3.0), (60, 1.0), (62, 2.0), (100, -0.5)] {
            l[i] = v;
        }
        let p = peaks(&l);
        assert_eq!(p, vec![20.5 / FPS, 62.0 / FPS]);

        // Grid from beats and downbeats.
        let beats: Vec<f64> = (0..40).map(|i| 0.3 + i as f64 * 0.5).collect();
        let t = Tracked { downbeats: beats.iter().skip(2).step_by(3).copied().collect(), beats, ..Tracked::default() };
        let g = grid(&t, false, |_| true).unwrap();
        assert!((g.bpm - 120.0).abs() < 1e-6 && (g.offset_s - 0.3).abs() < 1e-6);
        assert_eq!((g.beats_per_bar, g.downbeat_phase, g.other_phase), (3, 2, None));
        assert!(g.stability > 0.9 && g.confidence > 0.9);
    }

    /// Beats a grid holds only over a steady run between loose bars: the grid of the run, and where it holds; the
    /// later run for an ending. A steady window has no span.
    #[test]
    fn a_loose_window_grids_its_steady_run() {
        let loose = |i: usize| if i.is_multiple_of(2) { 0.07 } else { -0.06 };
        let track = |start: usize| {
            let beats: Vec<f64> = (0..60).map(|i| 0.3 + i as f64 * 0.5 + if (start..14).contains(&i) || i >= 44 { loose(i) } else { 0.0 }).collect();
            Tracked { downbeats: beats.iter().step_by(4).copied().collect(), beats, ..Tracked::default() }
        };
        // A minority of misplaced beats is rejected by the robust fit. In that case the
        // grid still holds for the whole song and the onset check need not run.
        assert_eq!(grid(&track(10), true, |_| panic!("stable grid")).unwrap().span_s, None);
        let t = track(0);
        let beats = &t.beats;
        let g = grid(&t, true, |_| true).unwrap();
        assert!(g.stability >= crate::automix::plan::MIN_STABILITY && (g.bpm - 120.0).abs() < 0.1, "{g:?}");
        assert_eq!(g.span_s, Some((beats[14], beats[43])), "{g:?}");
        assert_eq!(grid(&t, true, |_| false).unwrap().span_s, None, "a run whose beats the music does not have");
        let steady: Vec<f64> = (0..60).map(|i| 0.3 + i as f64 * 0.5).collect();
        assert_eq!(grid(&Tracked { downbeats: steady.iter().step_by(4).copied().collect(), beats: steady, ..Tracked::default() }, true, |_| true).unwrap().span_s, None);
    }

    #[test]
    fn alternate_beats_give_two_bars() {
        let beats: Vec<f64> = (0..40).map(|i| 0.3 + i as f64 * 0.5).collect();
        let t = Tracked { downbeats: beats.iter().skip(1).step_by(2).copied().collect(), beats, ..Tracked::default() };
        let g = grid(&t, false, |_| true).unwrap();
        assert_eq!(g.beats_per_bar, 4);
        let mut both = [g.downbeat_phase, g.other_phase.unwrap()];
        both.sort();
        assert_eq!(both, [1, 3]);
    }
}
