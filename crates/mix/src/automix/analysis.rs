//! Streaming front end of the track analysis: samples in at any rate and buffer size, per-frame feature curves
//! (onset, low-band onset, power, voice share, centroid, chroma) and 100 ms loudness blocks out. All per-sample
//! work (FFTs, K-weighting) is here; `finish` runs the cheap whole-track steps.
//!
//! The input is decimated by an integer factor to about 22 kHz with a boxcar filter (no resampler state; the
//! aliasing lands above 5 kHz where it does not matter). Timing downstream goes through `fps`.

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::Fft;
use nori_stretch::FftPlanner;

use super::loudness::Meter;
use super::{lead, vocal};
use crate::types::Edge;

pub(crate) const TARGET_RATE: f64 = 22050.0;
/// The longest song memory is set aside for whole.
const LONGEST_SIZED_MS: u64 = 3 * 3_600_000;
/// What an analysis of a song of unknown length is sized for.
const UNKNOWN_LENGTH_MS: u64 = 8 * 60_000;
/// Hop between onset frames, seconds (256 samples at 22.05 kHz, 86 frames/s).
const HOP_S: f64 = 256.0 / 22050.0;
/// Log-spaced bands for the spectral flux, 30 Hz up to 11 kHz (or Nyquist).
const BANDS: usize = 40;
const FLUX_LO_HZ: f64 = 30.0;
const FLUX_HI_HZ: f64 = 11000.0;
/// The "kick" band for downbeat voting and bass energy.
pub(crate) const LOW_HZ: f64 = 150.0;
/// The voice band.
pub(crate) const VOCAL_LO_HZ: f64 = 300.0;
pub(crate) const VOCAL_HI_HZ: f64 = 3400.0;
/// Log compression: linear below -60 dB, logarithmic above, so dither does not become onsets.
const GAMMA: f32 = 1000.0;
/// One chroma frame per this many onset frames (about 93 ms), from a 4x longer FFT.
pub(crate) const CHROMA_EVERY: usize = 8;
const CHROMA_LO_HZ: f64 = 100.0;
const CHROMA_HI_HZ: f64 = 2500.0;
/// Resolution of the whole-song pitch profile the key is read from: 10 cents.
pub(crate) const PITCH_SLOTS: usize = 120;
/// Peaks below this are too coarsely resolved by the long FFT (5.4 Hz bins) to say where A is.
const TUNING_LO_HZ: f64 = 250.0;
/// Where an onset frame sits relative to the end of its window, in hops; measured on click tracks
/// (`grid_lands_on_clicks`).
const FRAME_LAG_HOPS: f64 = 1.28;

/// The per-frame curves `finish` works from.
pub struct Features {
    /// Frames per second of the onset curves.
    pub fps: f64,
    /// Time of frame 0, seconds; frame `k` is at `t0 + k / fps`.
    pub t0: f64,
    /// Spectral flux, log-compressed, summed over bands.
    pub onset: Vec<f32>,
    /// The same below `LOW_HZ`.
    pub low_onset: Vec<f32>,
    /// Mean square of the frame, and of its part below `LOW_HZ`.
    pub power: Vec<f32>,
    pub low_power: Vec<f32>,
    /// Share of the frame's power in the voice band (`VOCAL_LO_HZ..VOCAL_HI_HZ`), 0..1.
    pub vocal: Vec<f32>,
    /// Spectral centroid of the frame in Hz: the track's brightness over time.
    pub centroid: Vec<f32>,
    /// Pitch-class magnitudes, one frame per `CHROMA_EVERY` onset frames; chroma frame `j` is at `chroma_t0 + j * chroma_step`.
    pub chroma: Vec<[f32; 12]>,
    pub chroma_t0: f64,
    pub chroma_step: f64,
    /// The whole song's pitch-class magnitudes in 10-cent slots from C at A = 440 Hz; the key is read from it.
    pub pitch: Vec<f64>,
    /// Magnitude-weighted sums of cos and sin of 2π × each spectral peak's offset from equal temperament;
    /// their angle is the tuning.
    pub tuning_cs: (f64, f64),
    /// The peaks' weight in all: how much of it their mean is, is how surely they are in one tuning.
    pub tuning_weight: f64,
    /// 100 ms mean squares at the native rate, K-weighted and plain.
    pub blocks_k: Vec<f32>,
    pub blocks_raw: Vec<f32>,
    pub(super) overview: Vec<u8>,
    pub duration_s: f64,
    /// Raw vocal activity, one value per `vocal::CURVE_EVERY` onset frames (`voice_curve`).
    pub voice: Vec<f32>,
    /// The voice band's loudness, dBFS, at the same frames.
    pub voice_loudness: Vec<f32>,
    /// The lead lacks the pitch and timbre changes expected of singing.
    pub instrumental: bool,
    /// What the rhythm model heard at the ends ([`super::finish_read`]).
    pub(super) lead: Option<lead::Lead>,
    /// The frame's spectrum in [`EDGE_HZ`]'s eight bands, in [`Features::band_db`] steps: its timbre.
    pub timbre: Vec<[u8; EDGE_BANDS]>,
    /// The file's first and last [`EDGE_FRAMES`] whole frames (about 200 ms); None for a shorter file.
    pub head: Option<Edge>,
    pub tail: Option<Edge>,
}

/// A frame's band levels kept in half-dB steps from this floor, dB.
const TIMBRE_FLOOR_DB: f32 = -100.0;
const TIMBRE_STEPS_PER_DB: f32 = 2.0;

/// Frames a file's edge is measured over: 200 ms of hops.
pub(crate) const EDGE_FRAMES: usize = 17;
/// The edge's bands, Hz: from 30 to each of these.
const EDGE_HZ: [f64; EDGE_BANDS + 1] = [30.0, 60.0, 150.0, 300.0, 600.0, 1_200.0, 2_400.0, 4_800.0, 9_600.0];
pub(crate) const EDGE_BANDS: usize = 8;
/// Which of them are the middle and which the highs of [`Edge::mids`] and [`Edge::highs`].
const MIDS: (usize, usize) = (2, 6);
const HIGHS: (usize, usize) = (6, 8);

/// A frame's power and its power in each of [`EDGE_HZ`]'s bands.
type EdgeFrame = (f32, [f32; EDGE_BANDS]);

/// A file's edge from its frames: the median of each power, so a single hit at the seam (a drum on its first beat)
/// does not stand for it.
fn edge_of(frames: &[EdgeFrame], chroma: [f64; 12], blocks: &[f32]) -> Edge {
    let median = |f: &dyn Fn(&EdgeFrame) -> f32| {
        let mut v: Vec<f32> = frames.iter().map(f).collect();
        v.sort_unstable_by(f32::total_cmp);
        10.0 * (v[v.len() / 2] + 1e-12).log10()
    };
    Edge {
        db: median(&|x| x.0),
        bass_percent: Vec::new(),
        waveform: Vec::new(),
        harmony: Vec::new(),
        parts: Vec::new(),
        mids: Vec::new(),
        highs: Vec::new(),
        tuning: 0.0,
        levels: blocks.chunks(2).map(|p| {
            let mean = p.iter().sum::<f32>() / p.len() as f32;
            (-20.0 * mean.max(1e-12).log10()).round() as u8
        }).collect(),
        bands: (0..EDGE_BANDS).map(|i| median(&|x| x.1[i])).collect(),
        chroma: chroma.into_iter().map(|v| v as f32).collect(),
    }
}

impl Features {
    /// Stereo level from the meter and bass share from the strongest spectral frame.
    /// Five bits of level (2 dB steps) and three of bass share cost at most 6 KB per song.
    fn waveform(&self, meter: &Meter, from_ms: i64, levels: usize) -> Vec<u8> {
        let frame = |ms: i64| (((ms as f64 / 1000.0 - self.t0) * self.fps).round() as usize).min(self.power.len());
        (0..levels * Edge::WAVE_PER_LEVEL).map(|i| {
            let at = from_ms + i as i64 * Edge::WAVE_MS;
            let peak = (frame(at)..frame(at + Edge::WAVE_MS)).max_by(|&a, &b| self.power[a].total_cmp(&self.power[b]));
            let power = meter.wave_power(at);
            let level = (31.0 + 5.0 * power.max(1e-12).log10()).round().clamp(0.0, 31.0) as u8;
            let bass = peak.map_or(0, |k| (7.0 * self.low_power[k] / self.power[k].max(1e-12)).round().clamp(0.0, 7.0) as u8);
            (level << 3) | bass
        }).collect()
    }

    /// Share of power below 150 Hz around each of the `n` level
    /// measurements from `from_ms`. Use the same second as the
    /// planner, so a kick between blocks doesn't switch the
    /// estimate on and off.
    fn bass_share(&self, from_ms: i64, n: usize) -> Vec<u8> {
        let frame = |ms: i64| (((ms as f64 / 1000.0 - self.t0) * self.fps).round().max(0.0) as usize).min(self.power.len());
        (0..n).map(|i| {
            let at = from_ms + i as i64 * Edge::LEVEL_MS + Edge::LEVEL_MS / 2;
            let (lo, hi) = (frame(at - 500), frame(at + 500));
            let full = self.power[lo..hi].iter().sum::<f32>();
            let low = self.low_power[lo..hi].iter().sum::<f32>();
            // A silent or phase-cancelled mono window gives no estimate.
            if full < 1e-8 { u8::MAX } else { (100.0 * low / full).round().clamp(0.0, 100.0) as u8 }
        }).collect()
    }

    /// The levels of the bands from `lo` to `hi` of [`EDGE_HZ`] over each of the `n` level measurements from `from_ms`.
    fn tone(&self, bins: &[(usize, usize); EDGE_BANDS], (lo, hi): (usize, usize), from_ms: i64, n: usize) -> Vec<u8> {
        let frame = |ms: i64| (((ms as f64 / 1000.0 - self.t0) * self.fps).round().max(0.0) as usize).min(self.timbre.len());
        (0..n).map(|i| {
            let at = from_ms + i as i64 * Edge::LEVEL_MS;
            let near = &self.timbre[frame(at)..frame(at + Edge::LEVEL_MS)];
            let power: f32 = near.iter().map(|t| (lo..hi).map(|b| 10f32.powf(0.1 * Self::band_db(t[b])) * (bins[b].1 - bins[b].0).max(1) as f32).sum::<f32>()).sum();
            (-20.0 * (power / near.len().max(1) as f32).max(1e-12).log10()).round().clamp(0.0, 255.0) as u8
        }).collect()
    }

    /// A [`Features::timbre`] step in dB, from silence at [`TIMBRE_FLOOR_DB`].
    pub fn band_db(step: u8) -> f32 {
        TIMBRE_FLOOR_DB + step as f32 / TIMBRE_STEPS_PER_DB
    }

    /// The song's vocal activity curve, as stored.
    pub fn voice_curve(&self) -> vocal::VocalCurve {
        vocal::VocalCurve::from_raw(&self.voice, &self.voice_loudness, self.fps, self.t0)
    }
}

/// A song measured as it is decoded, fed buffer by buffer.
pub struct AnalysisStream {
    a: Analyzer,
    channels: usize,
}

impl AnalysisStream {
    /// `expected_ms` (0 if unknown) sizes the buffers so feeding never reallocates.
    pub fn new(rate: u32, channels: usize, expected_ms: u64) -> Self {
        AnalysisStream { a: Analyzer::new(rate.max(1), expected_ms), channels: channels.clamp(1, 8) }
    }

    /// One that measures only the song's loudness.
    pub fn loudness(rate: u32, channels: usize, expected_ms: u64) -> Self {
        AnalysisStream { a: Analyzer::loudness(rate.max(1), expected_ms), channels: channels.clamp(1, 8) }
    }

    /// Interleaved float samples.
    pub fn feed_f32(&mut self, x: &[f32]) {
        if self.channels == 1 {
            self.a.feed(x);
        } else {
            self.a.feed_interleaved(x, self.channels, |v| v);
        }
    }

    /// [`Analyzer::music_ms`].
    pub fn music_ms(&self) -> (i64, i64) {
        self.a.music_ms()
    }

    pub fn into_analyzer(self) -> Analyzer {
        self.a
    }
}

pub struct Analyzer {
    onsets_only: bool,
    /// Only the loudness is measured ([`Analyzer::loudness`]).
    loudness_only: bool,
    rate: f64,
    dec: usize,
    sr: f64,
    acc: f32,
    acc_n: usize,
    /// The last `cn` decimated samples; `cn` is a power of two.
    ring: Vec<f32>,
    /// A stereo source's side, (L - R) / 2, decimated: the last `n` samples; 0 for mono.
    side_ring: Vec<f32>,
    side_acc: f32,
    /// Frames computed while `written` is at most this have side signal in their window.
    side_until: usize,
    /// The side's spectrum, `n / 2 + 1` bins.
    side_buf: Vec<Complex32>,
    written: usize,
    hop: usize,
    since_hop: usize,
    hops: usize,
    n: usize,
    cn: usize,
    fft: Arc<dyn Fft<f32>>,
    /// Half-size complex FFT (`cn / 2`) for the purely real chroma transform.
    cfft: Arc<dyn Fft<f32>>,
    /// `exp(-2πi k / cn)` for the bins unpacked from [`Self::cfft`].
    ctwiddle: Vec<Complex32>,
    /// Inclusive bin range unpacked from [`Self::cfft`] for chroma, pitch and tuning.
    mag_range: (usize, usize),
    win: Vec<f32>,
    cwin: Vec<f32>,
    /// Normalisers turning |X|² into the mean square of the windowed frame, and |X| into a sine amplitude.
    pow_norm: f32,
    amp_norm: f32,
    camp_norm: f32,
    /// The windowed frame, transformed from here into `buf` or `cbuf` (in place, the FFT would copy).
    input: Vec<Complex32>,
    buf: Vec<Complex32>,
    cbuf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// Cached `buf[k].norm_sqr()` for bins `0..n/2`, reused across onset, vocal and low-band sums.
    bin_pow: Vec<f32>,
    /// Bin range per flux band; bins are ascending so each band is contiguous.
    bands: Vec<(usize, usize)>,
    low_bins: usize,
    /// The bins in the voice band (`VOCAL_LO_HZ..=VOCAL_HI_HZ`).
    vocal_bins: std::ops::Range<usize>,
    prev: [f32; BANDS],
    prev_low: [f32; 8],
    level: [f32; BANDS],
    chroma_map: Vec<(u32, u8, f32)>,
    /// Chroma bin -> 10-cent pitch-class slot.
    pitch_map: Vec<(u32, u8)>,
    /// Long-FFT bins searched for tuning peaks, and a scratch row of their magnitudes.
    tune_bins: (usize, usize),
    mags: Vec<f32>,
    meter: Meter,
    samples: u64,
    voice: vocal::Tracker,
    /// Bin range per edge band.
    edge_bins: [(usize, usize); EDGE_BANDS],
    /// The first [`EDGE_FRAMES`] whole frames, and the last (`tail_at` the next written), of `whole_frames`.
    head: [EdgeFrame; EDGE_FRAMES],
    tail: [EdgeFrame; EDGE_FRAMES],
    tail_at: usize,
    whole_frames: usize,
    f: Features,
}

fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32).collect()
}

/// Whether every sample is a number.
fn all_finite(x: &[f32]) -> bool {
    x.iter().fold(0, |most, v| most.max(v.to_bits() & 0x7fff_ffff)) < f32::INFINITY.to_bits()
}

/// Each pair's mean.
fn halve(pairs: &[[f32; 2]], out: &mut [f32]) {
    for (o, [a, b]) in out.iter_mut().zip(pairs) {
        *o = (a + b) * 0.5;
    }
}

/// The sum of each of `x`, added in order, the three side by side.
fn sums(x: [&[f32]; 3]) -> [f32; 3] {
    let n = x[0].len().min(x[1].len()).min(x[2].len());
    let [mut a, mut b, mut c] = [-0.0f32; 3];
    for ((&p, &q), &r) in x[0][..n].iter().zip(&x[1][..n]).zip(&x[2][..n]) {
        a += p;
        b += q;
        c += r;
    }
    let m = x[0].len().min(x[1].len());
    for (&p, &q) in x[0][n..].iter().zip(&x[1][n..]) {
        a += p;
        b += q;
    }
    let from = |i: usize, at: usize, sum: f32| x[i][at..].iter().fold(sum, |s, v| s + v);
    [from(0, m, a), from(1, m, b), from(2, n, c)]
}

impl Analyzer {
    /// `expected_ms` (0 if unknown) only sizes the buffers up front.
    pub fn new(rate: u32, expected_ms: u64) -> Self {
        Self::with_mode(rate, expected_ms, false)
    }

    /// Measures nothing but the loudness, for [`Analyzer::lufs`]: the same as a full pass finds, at a fraction of the work.
    pub fn loudness(rate: u32, expected_ms: u64) -> Self {
        Analyzer { loudness_only: true, ..Self::with_mode(rate, expected_ms, false) }
    }

    /// Where the music heard so far starts and ends, ms, as `TrackAnalysis::silence_start_ms` and `silence_end_ms`; (0, 0) while
    /// all of it is silent.
    pub fn music_ms(&self) -> (i64, i64) {
        super::loudness::silence_trim(&self.meter.blocks_raw)
    }

    /// The integrated loudness of what was heard, as `TrackAnalysis::lufs`.
    pub fn lufs(mut self) -> f32 {
        self.meter.finish();
        super::loudness::integrated(&self.meter.blocks_k) as f32
    }

    /// Beat This! needs only the attacks on which to place its beats. Keep
    /// its mono window on the same clock and spectral flux as a full pass.
    #[cfg(any(test, feature = "neural-beats"))]
    pub(super) fn onsets(rate: u32, x: &[f32]) -> (Vec<f32>, f64, f64) {
        let mut a = Self::with_mode(rate, x.len() as u64 * 1000 / rate.max(1) as u64, true);
        a.feed(x);
        (a.f.onset, a.f.fps, a.f.t0)
    }

    fn with_mode(rate: u32, expected_ms: u64, onsets_only: bool) -> Self {
        let rate = rate.max(1000) as f64;
        let dec = ((rate / TARGET_RATE).round() as usize).max(1);
        let sr = rate / dec as f64;
        let n = ((0.04 * sr) as usize).next_power_of_two().max(256);
        let cn = n * 4;
        let hop = ((HOP_S * sr).round() as usize).max(1);
        let mut planner = FftPlanner::default();
        let fft = planner.forward(n);
        let chalf = cn / 2;
        let cfft = planner.forward(chalf);
        let scratch_len = fft.get_immutable_scratch_len().max(cfft.get_immutable_scratch_len());
        let (win, cwin) = (hann(n), hann(cn));
        let wsum: f32 = win.iter().sum();
        let w2: f32 = win.iter().map(|w| w * w).sum();
        let cwsum: f32 = cwin.iter().sum();

        let bin_hz = sr / n as f64;
        let hi = FLUX_HI_HZ.min(sr / 2.0 * 0.95);
        let mut bands = vec![(0usize, 0usize); BANDS];
        let span = (hi / FLUX_LO_HZ).ln();
        for i in 1..n / 2 {
            let f = i as f64 * bin_hz;
            if f < FLUX_LO_HZ || f > hi {
                continue;
            }
            let b = (((f / FLUX_LO_HZ).ln() / span * BANDS as f64) as usize).min(BANDS - 1);
            if bands[b].1 == 0 {
                bands[b].0 = i;
            }
            bands[b].1 = i + 1;
        }
        let low_bins = ((LOW_HZ / bin_hz) as usize + 1).min(8);
        let bin_of = |hz: f64| ((hz / bin_hz).round() as usize).clamp(1, n / 2);
        let edge_bins = core::array::from_fn(|i| (bin_of(EDGE_HZ[i]), bin_of(EDGE_HZ[i + 1])));
        let in_voice = |i: &usize| (VOCAL_LO_HZ..=VOCAL_HI_HZ).contains(&(*i as f64 * bin_hz));
        let vocal_bins = (1..n / 2).find(in_voice).map_or(0..0, |lo| lo..(lo..n / 2).take_while(in_voice).last().map_or(lo, |hi| hi + 1));

        let cbin_hz = sr / cn as f64;
        let mut chroma_map = Vec::new();
        let mut pitch_map = Vec::new();
        for i in 1..cn / 2 {
            let f = i as f64 * cbin_hz;
            if !(CHROMA_LO_HZ..=CHROMA_HI_HZ).contains(&f) {
                continue;
            }
            let p = 69.0 + 12.0 * (f / 440.0).log2();
            pitch_map.push((i as u32, ((p * 10.0).round() as i64).rem_euclid(PITCH_SLOTS as i64) as u8));
            let d = (p - p.round()).abs();
            let w = (1.0 - 2.0 * d).max(0.0);
            if w > 0.0 {
                chroma_map.push((i as u32, (p.round() as i64).rem_euclid(12) as u8, w as f32));
            }
        }

        // Sized for the whole song plus slack so nothing reallocates while it plays.
        // The length is the server's word, and a broken one (a length header read as 1,193 hours) would ask for
        // more memory than there is: a song longer than this grows its curves as it goes.
        let expected_ms = expected_ms.min(LONGEST_SIZED_MS);
        let expected_ms = if expected_ms == 0 { UNKNOWN_LENGTH_MS } else { expected_ms + expected_ms / 20 + 10_000 };
        let tune_bins = (((TUNING_LO_HZ / cbin_hz).ceil() as usize).max(2), ((CHROMA_HI_HZ / cbin_hz) as usize).min(cn / 2 - 2));
        let (plo, phi) = (pitch_map.first().map_or(0, |m| m.0 as usize), pitch_map.last().map_or(0, |m| m.0 as usize));
        let mag_range = (plo.min(tune_bins.0 - 1).max(1), phi.max(tune_bins.1 + 1).min(chalf - 1));
        let ctwiddle: Vec<Complex32> = (0..=mag_range.1)
            .map(|k| {
                let a = -std::f64::consts::TAU * k as f64 / cn as f64;
                Complex32::new(a.cos() as f32, a.sin() as f32)
            })
            .collect();
        let frames = (expected_ms as f64 / 1000.0 / HOP_S) as usize + 16;
        let blocks = (expected_ms / 100) as usize + 4;
        Analyzer {
            onsets_only,
            loudness_only: false,
            rate,
            dec,
            sr,
            acc: 0.0,
            acc_n: 0,
            ring: vec![0.0; cn],
            side_ring: vec![0.0; n],
            side_acc: 0.0,
            side_until: 0,
            side_buf: vec![Complex32::default(); n / 2 + 1],
            written: 0,
            hop,
            since_hop: 0,
            hops: 0,
            n,
            cn,
            fft,
            cfft,
            ctwiddle,
            mag_range,
            win,
            cwin,
            pow_norm: 2.0 / (n as f32 * w2),
            amp_norm: 2.0 / wsum,
            camp_norm: 2.0 / cwsum,
            input: vec![Complex32::default(); n.max(chalf)],
            buf: vec![Complex32::default(); n],
            cbuf: vec![Complex32::default(); chalf],
            scratch: vec![Complex32::default(); scratch_len],
            bin_pow: vec![0.0; n / 2],
            bands,
            low_bins,
            vocal_bins,
            prev: [0.0; BANDS],
            prev_low: [0.0; 8],
            level: [0.0; BANDS],
            chroma_map,
            pitch_map,
            tune_bins,
            mags: vec![0.0; cn / 2],
            meter: Meter::new(rate, blocks),
            samples: 0,
            voice: vocal::Tracker::new(n, hop, sr, 2.0 / wsum, frames),
            edge_bins,
            head: [(0.0, [0.0; EDGE_BANDS]); EDGE_FRAMES],
            tail: [(0.0, [0.0; EDGE_BANDS]); EDGE_FRAMES],
            tail_at: 0,
            whole_frames: 0,
            f: Features {
                fps: sr / hop as f64,
                // Frame k is computed once (k + 1) hops have arrived.
                t0: hop as f64 * (1.0 - FRAME_LAG_HOPS) / sr,
                onset: Vec::with_capacity(frames),
                low_onset: Vec::with_capacity(frames),
                power: Vec::with_capacity(frames),
                low_power: Vec::with_capacity(frames),
                vocal: Vec::with_capacity(frames),
                centroid: Vec::with_capacity(frames),
                timbre: Vec::with_capacity(frames),
                chroma: Vec::with_capacity(frames / CHROMA_EVERY + 2),
                chroma_t0: 0.0,
                chroma_step: (hop * CHROMA_EVERY) as f64 / sr,
                pitch: vec![0.0; PITCH_SLOTS],
                tuning_cs: (0.0, 0.0),
                tuning_weight: 0.0,
                blocks_k: Vec::new(),
                blocks_raw: Vec::new(),
                overview: Vec::new(),
                duration_s: 0.0,
                voice: Vec::new(),
                voice_loudness: Vec::new(),
                instrumental: false,
                lead: None,
                head: None,
                tail: None,
            },
        }
    }

    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Mono samples in [-1, 1].
    pub fn feed(&mut self, x: &[f32]) {
        if !self.onsets_only {
            self.meter.feed(x);
        }
        if self.loudness_only {
            self.samples += x.len() as u64;
            return;
        }
        for v in x {
            let v = if v.is_finite() { *v } else { 0.0 };
            self.acc += v;
            self.acc_n += 1;
            if self.acc_n == self.dec {
                let s = self.acc / self.dec as f32;
                (self.acc, self.acc_n) = (0.0, 0);
                self.push(s, 0.0);
            }
        }
        self.samples += x.len() as u64;
    }

    /// The side, (L - R) / 2, contributes to stereo power and vocal centering.
    /// The other measurements use the mid, (L + R) / 2.
    fn feed_stereo(&mut self, mid: &[f32], side: &[f32]) {
        self.meter.feed_stereo(mid, side);
        let len = mid.len().min(side.len());
        if self.loudness_only {
            self.samples += len as u64;
            return;
        }
        if self.dec == 2 && self.acc_n == 0 && all_finite(&mid[..len]) && all_finite(&side[..len]) {
            let pairs = len / 2;
            let (m_pairs, m_rem) = mid[..len].as_chunks::<2>();
            let (s_pairs, s_rem) = side[..len].as_chunks::<2>();
            let cn_mask = self.cn - 1;
            let n_mask = self.n - 1;
            let mut k = 0;
            while k < pairs {
                let run = (self.hop - self.since_hop).min(pairs - k);
                let (mut mids, mut sides) = (&m_pairs[k..k + run], &s_pairs[k..k + run]);
                // In stretches neither ring wraps in, so they vectorize.
                while !mids.is_empty() {
                    let (at, side_at) = (self.written & cn_mask, self.written & n_mask);
                    let n = mids.len().min(self.cn - at).min(self.n - side_at);
                    let side = &mut self.side_ring[side_at..side_at + n];
                    halve(&mids[..n], &mut self.ring[at..at + n]);
                    halve(&sides[..n], side);
                    if let Some(last) = side.iter().rposition(|s| *s != 0.0) {
                        self.side_until = self.written + last + self.n;
                    }
                    self.written += n;
                    (mids, sides) = (&mids[n..], &sides[n..]);
                }
                self.since_hop += run;
                k += run;
                if self.since_hop == self.hop {
                    self.since_hop = 0;
                    self.frame();
                }
            }
            if let (&[v], &[s]) = (m_rem, s_rem) {
                self.acc = v;
                self.side_acc = s;
                self.acc_n = 1;
            }
            self.samples += len as u64;
            return;
        }
        for (v, s) in mid[..len].iter().zip(&side[..len]) {
            let v = if v.is_finite() { *v } else { 0.0 };
            let s = if s.is_finite() { *s } else { 0.0 };
            self.acc += v;
            self.side_acc += s;
            self.acc_n += 1;
            if self.acc_n == self.dec {
                let (v, s) = (self.acc / self.dec as f32, self.side_acc / self.dec as f32);
                (self.acc, self.side_acc, self.acc_n) = (0.0, 0.0, 0);
                self.push(v, s);
            }
        }
        self.samples += len as u64;
    }

    /// Interleaved frames of `channels` samples, averaged to mono; `load` converts a sample to [-1, 1]. Stereo also
    /// feeds the side to the vocal curve.
    pub fn feed_interleaved<T: Copy>(&mut self, x: &[T], channels: usize, load: impl Fn(T) -> f32) {
        let channels = channels.max(1);
        let scale = 1.0 / channels as f32;
        let mut mono = [0f32; 256];
        if channels == 2 {
            let mut side = [0f32; 256];
            for chunk in x.chunks(512) {
                let frames = chunk.len() / 2;
                for ((p, m), s) in chunk.as_chunks::<2>().0.iter().zip(&mut mono).zip(&mut side) {
                    let (l, r) = (load(p[0]), load(p[1]));
                    *m = (l + r) * scale;
                    *s = (l - r) * scale;
                }
                self.feed_stereo(&mono[..frames], &side[..frames]);
            }
            return;
        }
        for chunk in x.chunks(256 * channels) {
            let frames = chunk.len() / channels;
            for (i, frame) in chunk.chunks_exact(channels).enumerate() {
                mono[i] = frame.iter().map(|s| load(*s)).sum::<f32>() * scale;
            }
            self.feed(&mono[..frames]);
        }
    }

    #[inline]
    fn push(&mut self, s: f32, side: f32) {
        let mask = self.cn - 1;
        self.side_ring[self.written & (self.n - 1)] = side;
        if side != 0.0 {
            self.side_until = self.written + self.n;
        }
        self.ring[self.written & mask] = s;
        self.written += 1;
        self.since_hop += 1;
        if self.since_hop == self.hop {
            self.since_hop = 0;
            self.frame();
        }
    }

    /// Copies the last `len` samples, windowed, into `out` (split at ring wrap to vectorize).
    fn window_into(ring: &[f32], written: usize, win: &[f32], out: &mut [Complex32]) {
        let (cn, len) = (ring.len(), win.len());
        let start = written.wrapping_sub(len) & (cn - 1);
        let first = (cn - start).min(len);
        for ((o, &r), &w) in out[..first].iter_mut().zip(&ring[start..start + first]).zip(&win[..first]) {
            *o = Complex32::new(r * w, 0.0);
        }
        for ((o, &r), &w) in out[first..].iter_mut().zip(&ring[..len - first]).zip(&win[first..]) {
            *o = Complex32::new(r * w, 0.0);
        }
    }

    /// Copies the whole `ring` (`cn` real samples), windowed, packed as even/odd pairs into `cn / 2` complex slots.
    fn window_real_into(ring: &[f32], written: usize, win: &[f32], out: &mut [Complex32]) {
        let cn = ring.len();
        let start = written.wrapping_sub(cn) & (cn - 1);
        let first = cn - start;
        let first_pairs = first / 2;
        for ((o, &[r0, r1]), &[w0, w1]) in out[..first_pairs].iter_mut().zip(ring[start..].as_chunks::<2>().0).zip(win.as_chunks::<2>().0) {
            *o = Complex32::new(r0 * w0, r1 * w1);
        }
        if first.is_multiple_of(2) {
            for ((o, &[r0, r1]), &[w0, w1]) in out[first_pairs..].iter_mut().zip(ring[..start].as_chunks::<2>().0).zip(win[first..].as_chunks::<2>().0) {
                *o = Complex32::new(r0 * w0, r1 * w1);
            }
        } else {
            out[first_pairs] = Complex32::new(ring[cn - 1] * win[first - 1], ring[0] * win[first]);
            for ((o, &[r0, r1]), &[w0, w1]) in out[first_pairs + 1..].iter_mut().zip(ring[1..start].as_chunks::<2>().0).zip(win[first + 1..].as_chunks::<2>().0) {
                *o = Complex32::new(r0 * w0, r1 * w1);
            }
        }
    }

    /// Mid windowed into the real part, side into the imaginary part: one FFT gives both spectra.
    fn window_pair_into(ring: &[f32], side: &[f32], written: usize, win: &[f32], out: &mut [Complex32]) {
        let (cn, n) = (ring.len(), side.len());
        let start = written.wrapping_sub(n);
        let mut r_at = start & (cn - 1);
        let mut s_at = start & (n - 1);
        let mut done = 0;
        while done < n {
            let chunk = (cn - r_at).min(n - s_at).min(n - done);
            let dst = &mut out[done..done + chunk];
            let rs = &ring[r_at..r_at + chunk];
            let ss = &side[s_at..s_at + chunk];
            let ws = &win[done..done + chunk];
            for (((o, &r), &s), &w) in dst.iter_mut().zip(rs).zip(ss).zip(ws) {
                *o = Complex32::new(r * w, s * w);
            }
            done += chunk;
            r_at = (r_at + chunk) & (cn - 1);
            s_at = (s_at + chunk) & (n - 1);
        }
    }

    fn frame(&mut self) {
        if self.written <= self.side_until {
            // Split the two spectra: X_mid[k] = (Z[k] + Z*[n-k]) / 2, X_side[k] = (Z[k] - Z*[n-k]) / 2i. Only bins
            // 0..=n/2 are read later, so the mid is written over them in place.
            let n = self.n;
            Self::window_pair_into(&self.ring, &self.side_ring, self.written, &self.win, &mut self.input[..n]);
            self.fft.process_immutable_with_scratch(&self.input[..n], &mut self.buf, &mut self.scratch);
            let split = |a: Complex32, b: Complex32| {
                let (b, half) = (b.conj(), Complex32::new(0.0, -0.5));
                ((a + b) * 0.5, (a - b) * half)
            };
            for k in [0, n / 2] {
                (self.buf[k], self.side_buf[k]) = split(self.buf[k], self.buf[k]);
            }
            let (low, high) = self.buf.split_at_mut(n / 2 + 1);
            for ((a, b), side) in low[1..n / 2].iter_mut().zip(high.iter().rev()).zip(&mut self.side_buf[1..n / 2]) {
                (*a, *side) = split(*a, *b);
            }
            self.voice.frame_stereo(&self.buf, &self.side_buf);
        } else {
            let n = self.n;
            Self::window_into(&self.ring, self.written, &self.win, &mut self.input[..n]);
            self.fft.process_immutable_with_scratch(&self.input[..n], &mut self.buf, &mut self.scratch);
            if !self.onsets_only {
                self.voice.frame(&self.buf);
            }
        }

        let mut total = 0f32;
        let mut low = 0f32;
        let mut fsum = 0f64;
        let mut flux_low = 0f32;
        let bin_hz = self.sr / self.n as f64;
        let half = self.n / 2;
        let bp = &mut self.bin_pow[..half];
        bp[0] = 0.0;
        for (p, c) in bp[1..].iter_mut().zip(&self.buf[1..half]) {
            *p = c.norm_sqr();
        }
        // A sum in order goes no faster than one addition after another, so several are made side by side.
        let mut whole = |bins: std::ops::Range<usize>| {
            let mut sum = -0.0f32;
            for (k, &p) in bins.clone().zip(&bp[bins]) {
                total += p;
                fsum += k as f64 * p as f64;
                sum += p;
            }
            sum
        };
        let mut flux = 0f32;
        let mut next = 1;
        for (b, &(lo, hi)) in self.bands.iter().enumerate() {
            if hi <= lo {
                continue;
            }
            // The bands follow on from each other, with bins of none only below and above them all.
            whole(next..lo);
            let p = whole(lo..hi);
            next = hi;
            let l = (1.0 + GAMMA * (p / (hi - lo) as f32).sqrt() * self.amp_norm).ln();
            flux += (l - self.prev[b]).max(0.0);
            self.level[b] = l;
        }
        whole(next..half);
        self.prev = self.level;
        self.f.onset.push(flux);
        if self.onsets_only {
            return;
        }
        fsum *= bin_hz;
        for (prev, &p) in self.prev_low[1..self.low_bins.min(half)].iter_mut().zip(&bp[1..]) {
            low += p;
            let l = (1.0 + GAMMA * p.sqrt() * self.amp_norm).ln();
            flux_low += (l - *prev).max(0.0);
            *prev = l;
        }
        // A whole frame (its window all inside the file) counts towards its edges.
        let band = |i: usize| &bp[self.edge_bins[i].0..self.edge_bins[i].1];
        // The longest together.
        let [e7, e6, vocal] = sums([band(7), band(6), &bp[self.vocal_bins.clone()]]);
        let [e5, e4, e3] = sums([band(5), band(4), band(3)]);
        let [e2, e1, e0] = sums([band(2), band(1), band(0)]);
        let mut edge: [f32; EDGE_BANDS] = [e0, e1, e2, e3, e4, e5, e6, e7];
        for (e, (lo, hi)) in edge.iter_mut().zip(self.edge_bins) {
            // At low sample rates a whole band can lie above Nyquist.
            *e = *e / (hi - lo).max(1) as f32 * self.pow_norm;
        }
        let step = |p: f32| ((10.0 * (p + 1e-12).log10() - TIMBRE_FLOOR_DB) * TIMBRE_STEPS_PER_DB).round().clamp(0.0, 255.0) as u8;
        self.f.timbre.push(edge.map(step));
        if self.written >= self.n {
            if self.whole_frames < EDGE_FRAMES {
                self.head[self.whole_frames] = (total * self.pow_norm, edge);
            }
            self.tail[self.tail_at] = (total * self.pow_norm, edge);
            self.tail_at = (self.tail_at + 1) % EDGE_FRAMES;
            self.whole_frames += 1;
        }
        self.f.low_onset.push(flux_low);
        self.f.power.push(total * self.pow_norm);
        self.f.low_power.push(low * self.pow_norm);
        self.f.vocal.push(vocal / (total + 1e-12));
        self.f.centroid.push((fsum / (total as f64 + 1e-9)) as f32);

        if self.hops.is_multiple_of(CHROMA_EVERY) {
            if self.hops == 0 {
                self.f.chroma_t0 = (self.written as f64 - self.cn as f64 / 2.0) / self.sr;
            }
            let chalf = self.cn / 2;
            Self::window_real_into(&self.ring, self.written, &self.cwin, &mut self.input[..chalf]);
            self.cfft.process_immutable_with_scratch(&self.input[..chalf], &mut self.cbuf, &mut self.scratch);
            let (lo, hi) = self.mag_range;
            let mirrored = self.cbuf[chalf - hi..=chalf - lo].iter().rev();
            for (((&z, zc), &twiddle), mag) in self.cbuf[lo..=hi].iter().zip(mirrored).zip(&self.ctwiddle[lo..=hi]).zip(&mut self.mags[lo..=hi]) {
                let zc = zc.conj();
                let even = (z + zc) * 0.5;
                let odd = Complex32::new((z.im - zc.im) * 0.5, (zc.re - z.re) * 0.5);
                *mag = (even + twiddle * odd).norm() * self.camp_norm;
            }
            let mut c = [0f32; 12];
            for &(bin, pc, w) in &self.chroma_map {
                c[pc as usize] += w * self.mags[bin as usize];
            }
            self.f.chroma.push(c);
            for &(bin, slot) in &self.pitch_map {
                self.f.pitch[slot as usize] += self.mags[bin as usize] as f64;
            }
            self.tuning_peaks();
        }
        self.hops += 1;
    }

    /// Adds this chroma frame's peaks (parabola-refined) to the tuning estimate, weighted by magnitude.
    fn tuning_peaks(&mut self) {
        let (lo, hi) = self.tune_bins;
        let m = &self.mags;
        let floor = 0.05 * m[lo..=hi].iter().fold(0f32, |a, v| a.max(*v));
        if floor <= 1e-7 {
            return;
        }
        let cbin_hz = self.sr / self.cn as f64;
        let (mut cs, mut sn, mut weight) = (0.0, 0.0, 0.0);
        for i in lo..=hi {
            if m[i] > floor && m[i] > m[i - 1] && m[i] >= m[i + 1] {
                let (a, b, c) = ((m[i - 1] as f64).max(1e-12).ln(), (m[i] as f64).ln(), (m[i + 1] as f64).max(1e-12).ln());
                let d = a - 2.0 * b + c;
                let delta = if d.abs() < 1e-12 { 0.0 } else { (0.5 * (a - c) / d).clamp(-0.5, 0.5) };
                let semis = 12.0 * ((i as f64 + delta) * cbin_hz / 440.0).log2();
                let frac = semis - semis.round();
                let w = m[i] as f64;
                weight += w;
                cs += w * (2.0 * std::f64::consts::PI * frac).cos();
                sn += w * (2.0 * std::f64::consts::PI * frac).sin();
            }
        }
        self.f.tuning_cs.0 += cs;
        self.f.tuning_cs.1 += sn;
        self.f.tuning_weight += weight;
    }

    /// Everything measured so far; the analyser is reset.
    pub fn take_features(&mut self) -> Features {
        self.meter.finish();
        let (fps, t0, chroma_step) = (self.f.fps, self.f.t0, self.f.chroma_step);
        let mut f = std::mem::replace(
            &mut self.f,
            Features {
                fps,
                t0,
                onset: Vec::new(),
                low_onset: Vec::new(),
                power: Vec::new(),
                low_power: Vec::new(),
                vocal: Vec::new(),
                centroid: Vec::new(),
                timbre: Vec::new(),
                chroma: Vec::new(),
                chroma_t0: 0.0,
                chroma_step,
                pitch: vec![0.0; PITCH_SLOTS],
                tuning_cs: (0.0, 0.0),
                tuning_weight: 0.0,
                blocks_k: Vec::new(),
                blocks_raw: Vec::new(),
                overview: Vec::new(),
                duration_s: 0.0,
                voice: Vec::new(),
                voice_loudness: Vec::new(),
                instrumental: false,
                lead: None,
                head: None,
                tail: None,
            },
        );
        f.instrumental = self.voice.instrumental();
        (f.voice, f.voice_loudness) = self.voice.take();
        f.blocks_k = std::mem::take(&mut self.meter.blocks_k);
        f.overview = self.meter.overview();
        f.duration_s = self.samples as f64 / self.rate;
        if self.whole_frames >= EDGE_FRAMES {
            let span = EDGE_FRAMES as f64 / f.fps;
            let (head, tail) = self.meter.stereo_ends();
            let mut first = edge_of(&self.head, super::structure::chroma_between(&f, 0.0, span), head);
            first.waveform = f.waveform(&self.meter, 0, first.levels.len());
            first.bass_percent = f.bass_share(0, first.levels.len());
            (first.mids, first.highs) = (f.tone(&self.edge_bins, MIDS, 0, first.levels.len()), f.tone(&self.edge_bins, HIGHS, 0, first.levels.len()));
            f.head = Some(first);
            let mut last = edge_of(&self.tail, super::structure::chroma_between(&f, f.duration_s - span, f.duration_s), tail);
            let n = last.levels.len();
            let from = ((f.duration_s * 1000.0) as i64 - n as i64 * Edge::LEVEL_MS).max(0);
            last.waveform = f.waveform(&self.meter, from, n);
            last.bass_percent = f.bass_share(from, n);
            (last.mids, last.highs) = (f.tone(&self.edge_bins, MIDS, from, n), f.tone(&self.edge_bins, HIGHS, from, n));
            f.tail = Some(last);
        }
        f.blocks_raw = std::mem::take(&mut self.meter.blocks_raw);
        self.reset();
        f
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.side_ring.fill(0.0);
        (self.side_acc, self.side_until) = (0.0, 0);
        (self.written, self.since_hop, self.hops, self.samples, self.acc, self.acc_n) = (0, 0, 0, 0, 0.0, 0);
        (self.prev, self.prev_low) = ([0.0; BANDS], [0.0; 8]);
        (self.tail_at, self.whole_frames) = (0, 0);
        self.meter.reset();
        self.voice.reset();
        for v in [&mut self.f.onset, &mut self.f.low_onset, &mut self.f.power, &mut self.f.low_power, &mut self.f.vocal, &mut self.f.centroid] {
            v.clear();
        }
        self.f.timbre.clear();
        self.f.chroma.clear();
        self.f.pitch.iter_mut().for_each(|v| *v = 0.0);
        (self.f.tuning_cs, self.f.tuning_weight) = ((0.0, 0.0), 0.0);
    }
}
