//! Level measurements: BS.1770 loudness, silence trims, hidden-track gaps and MixRamp points, all read from
//! 100 ms blocks measured while the audio streams.

/// Block length for every level measurement.
pub(crate) const BLOCK_MS: i64 = 100;
/// Keep only the first and last minute of unweighted stereo level.
const END_BLOCKS: usize = crate::types::Edge::LEVELS * (crate::types::Edge::LEVEL_MS / BLOCK_MS) as usize;
/// The intro starts on a block boundary. The last minute can start anywhere in one.
const SLICES: usize = 10;
/// Silence trim threshold, dBFS RMS.
pub(crate) const SILENCE_DB: f64 = -55.0;
/// MixRamp threshold relative to integrated loudness, dB.
pub(crate) const MIXRAMP_DB: f64 = -17.0;
/// A loop's slice jumps by as much as its level drifts each time round: more than this is not steady, dB.
pub(crate) const STEADY_DB: f64 = 3.0;

/// BS.1770's K-weighting: the head's shelf and the high-pass, as one fourth-order filter (libebur128's
/// coefficients, MIT).
struct KWeighting {
    b: [f64; 5],
    a: [f64; 5],
    state: [f64; 5],
}

impl KWeighting {
    #[allow(non_snake_case)]
    fn new(rate: f64) -> Self {
        let (f0, G, Q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let K = (std::f64::consts::PI * f0 / rate).tan();
        let Vh = 10f64.powf(G / 20.0);
        let Vb = Vh.powf(0.4996667741545416);
        let a0 = 1.0 + K / Q + K * K;
        let pb = [(Vh + Vb * K / Q + K * K) / a0, 2.0 * (K * K - Vh) / a0, (Vh - Vb * K / Q + K * K) / a0];
        let pa = [1.0, 2.0 * (K * K - 1.0) / a0, (1.0 - K / Q + K * K) / a0];
        let (f0, Q) = (38.13547087602444, 0.5003270373238773);
        let K = (std::f64::consts::PI * f0 / rate).tan();
        let rb = [1.0, -2.0, 1.0];
        let ra = [1.0, 2.0 * (K * K - 1.0) / (1.0 + K / Q + K * K), (1.0 - K / Q + K * K) / (1.0 + K / Q + K * K)];
        let product = |p: [f64; 3], r: [f64; 3]| [p[0] * r[0], p[0] * r[1] + p[1] * r[0], p[0] * r[2] + p[1] * r[1] + p[2] * r[0], p[1] * r[2] + p[2] * r[1], p[2] * r[2]];
        KWeighting { b: product(pb, rb), a: product(pa, ra), state: [0.0; 5] }
    }

    /// The sum of the squares of `x` filtered.
    fn sum_of_squares(&mut self, x: &[f32]) -> f64 {
        let [_, a1, a2, a3, a4] = self.a;
        let [b0, b1, b2, b3, b4] = self.b;
        let [_, mut s1, mut s2, mut s3, mut s4] = self.state;
        let mut sum = 0.0;
        let (chunks, rest) = x.as_chunks::<4>();
        for &[v0, v1, v2, v3] in chunks {
            // Keep `a1 * s1` last so the loop-carried `s1 -> s0` path is one multiply and one subtract.
            let t0 = (v0 as f64 - (a4 * s4 + a3 * s3 + a2 * s2)) - a1 * s1;
            let y0 = b0 * t0 + (b1 * s1 + b2 * s2) + (b3 * s3 + b4 * s4);
            let t1 = (v1 as f64 - (a4 * s3 + a3 * s2 + a2 * s1)) - a1 * t0;
            let y1 = b0 * t1 + (b1 * t0 + b2 * s1) + (b3 * s2 + b4 * s3);
            let t2 = (v2 as f64 - (a4 * s2 + a3 * s1 + a2 * t0)) - a1 * t1;
            let y2 = b0 * t2 + (b1 * t1 + b2 * t0) + (b3 * s1 + b4 * s2);
            let t3 = (v3 as f64 - (a4 * s1 + a3 * t0 + a2 * t1)) - a1 * t2;
            let y3 = b0 * t3 + (b1 * t2 + b2 * t1) + (b3 * t0 + b4 * s1);
            sum += (y0 * y0 + y1 * y1) + (y2 * y2 + y3 * y3);
            (s4, s3, s2, s1) = (t0, t1, t2, t3);
        }
        for &v in rest {
            let s0 = (v as f64 - (a4 * s4 + a3 * s3 + a2 * s2)) - a1 * s1;
            let y = b0 * s0 + (b1 * s1 + b2 * s2) + (b3 * s3 + b4 * s4);
            (s4, s3, s2, s1) = (s3, s2, s1, s0);
            sum += y * y;
        }
        let s = &mut self.state;
        *s = [s1, s1, s2, s3, s4];
        // A decaying silence would otherwise run on in subnormals, slow on some CPUs.
        for v in s.iter_mut().filter(|v| v.abs() < f64::EPSILON) {
            *v = 0.0;
        }
        sum
    }
}

/// Streaming 100 ms block meter: each block's mean square, K-weighted and plain. [`integrated`] gates the
/// blocks.
pub struct Meter {
    k: KWeighting,
    rate: usize,
    n: usize,
    acc_k: f64,
    acc_raw: f64,
    acc_side: f64,
    stereo: Vec<f32>,
    // Reuse the native-rate stereo slices for the display. The beat and loudness
    // measurements keep their mono input even when left and right cancel.
    wave: Vec<f32>,
    /// Energy already stored from this block, and a ring of the last minute in 10 ms slices.
    stored: f64,
    tail: Vec<f32>,
    /// Mean square per block, K-weighted.
    pub blocks_k: Vec<f32>,
    /// Mean square per block, unweighted.
    pub blocks_raw: Vec<f32>,
}

impl Meter {
    pub fn new(rate: f64, expected_blocks: usize) -> Self {
        let rate = (rate.round() as u32).clamp(16, 2_822_400);
        Meter {
            k: KWeighting::new(rate as f64),
            rate: rate as usize,
            n: 0,
            acc_k: 0.0,
            acc_raw: 0.0,
            acc_side: 0.0,
            stereo: Vec::with_capacity(2 * END_BLOCKS),
            wave: Vec::with_capacity(expected_blocks * SLICES),
            stored: 0.0,
            tail: Vec::with_capacity(END_BLOCKS * SLICES),
            blocks_k: Vec::with_capacity(expected_blocks),
            blocks_raw: Vec::with_capacity(expected_blocks),
        }
    }

    /// Mono samples in [-1, 1]; non-finite samples count as silence.
    pub fn feed(&mut self, x: &[f32]) {
        self.feed_stereo(x, &[]);
    }

    /// Round block boundaries, not lengths. At 11,025 Hz the blocks alternate
    /// between 1,103 and 1,102 samples and still add up to a second.
    fn block(&self) -> usize {
        let start = (self.blocks_raw.len() % 10) * self.rate + 5;
        (start + self.rate) / 10 - start / 10
    }

    pub(super) fn feed_stereo(&mut self, mut x: &[f32], mut side: &[f32]) {
        let slices = SLICES.min(self.rate / 10);
        while !x.is_empty() {
            let block = self.block();
            let slice = self.n * slices / block;
            let until = ((slice + 1) * block).div_ceil(slices);
            let (part, rest) = x.split_at((until - self.n).min(x.len()));
            if !side.is_empty() {
                let (s, tail) = side.split_at(part.len());
                let energy = sum_of_squares(s);
                if energy.is_finite() {
                    self.acc_side += energy;
                }
                side = tail;
            }
            // Non-finite samples make the sum non-finite; only then are they cleaned one by one.
            let raw = sum_of_squares(part);
            if raw.is_finite() {
                self.add(part, raw);
            } else {
                let mut clean = [0f32; 256];
                for c in part.chunks(clean.len()) {
                    for (d, v) in clean.iter_mut().zip(c) {
                        *d = if v.is_finite() { *v } else { 0.0 };
                    }
                    let clean = &clean[..c.len()];
                    self.add(clean, sum_of_squares(clean));
                }
            }
            if self.n == until {
                let energy = self.acc_raw + self.acc_side;
                let part = (energy - self.stored) as f32;
                let start = (slice * block).div_ceil(slices);
                self.wave.push(part / (until - start) as f32);
                if self.tail.len() < END_BLOCKS * slices {
                    self.tail.push(part);
                } else {
                    self.tail[(self.blocks_raw.len() % END_BLOCKS) * slices + slice] = part;
                }
                self.stored = energy;
                if self.n == block {
                    self.flush_block();
                }
            }
            x = rest;
        }
    }

    fn add(&mut self, x: &[f32], raw: f64) {
        self.acc_k += self.k.sum_of_squares(x);
        self.acc_raw += raw;
        self.n += x.len();
    }

    fn flush_block(&mut self) {
        if self.n == 0 {
            return;
        }
        self.blocks_k.push((self.acc_k / self.n as f64) as f32);
        // Mean power of the two channels is mid power plus side power.
        // Leave the mono measurements used for song cues and LUFS alone.
        if self.stereo.len() < END_BLOCKS {
            self.stereo.push(((self.acc_raw + self.acc_side) / self.n as f64) as f32);
        }
        self.blocks_raw.push((self.acc_raw / self.n as f64) as f32);
        self.stored = 0.0;
        (self.acc_k, self.acc_raw, self.acc_side, self.n) = (0.0, 0.0, 0.0, 0);
    }

    /// The planner counts back from the end of the audio, even when the
    /// loudness meter drops or rounds up its last block. Split just the slice
    /// straddling each boundary. The final partial slice is known exactly.
    fn finish_tail(&mut self) {
        let slices = SLICES.min(self.rate / 10);
        if self.tail.len() < END_BLOCKS * slices {
            return;
        }
        let block = self.block();
        let offset = self.n * slices;
        self.tail.rotate_left((self.blocks_raw.len() % END_BLOCKS) * slices + offset / block);
        let fraction = (offset % block) as f32 / block as f32;
        let last = (self.acc_raw + self.acc_side - self.stored) as f32;
        let mut before = self.tail[0] * fraction;
        for (i, chunk) in self.tail.chunks_exact(slices).enumerate() {
            let after = self.tail.get((i + 1) * slices).map_or(last, |v| v * fraction);
            let energy = chunk.iter().sum::<f32>() - before + after;
            self.stereo.push(energy * 10.0 / self.rate as f32);
            before = after;
        }
    }

    /// Closes a partial last block when at least a quarter full (a shorter one would read as a fade).
    pub fn finish(&mut self) {
        let slices = SLICES.min(self.rate / 10);
        let block = self.block();
        let slice = self.n * slices / block;
        let start = (slice * block).div_ceil(slices);
        if self.n > start {
            self.wave.push((self.acc_raw + self.acc_side - self.stored) as f32 / (self.n - start) as f32);
        }
        self.finish_tail();
        self.tail.clear();
        if self.n * 4 >= self.block() {
            self.flush_block();
        }
        self.stored = 0.0;
        (self.acc_k, self.acc_raw, self.acc_side, self.n) = (0.0, 0.0, 0.0, 0);
    }

    pub(super) fn overview(&self) -> Vec<u8> {
        if self.wave.is_empty() { return vec![]; }
        let count = crate::types::TrackAnalysis::OVERVIEW_BINS;
        let bin = |i| i * self.wave.len() / count;
        (0..count).map(|i| {
            let start = bin(i);
            let end = bin(i + 1).max(start + 1);
            let peak = self.wave[start..end].iter().copied().fold(0., f32::max);
            (255. * peak.sqrt().sqrt()).round() as u8
        }).collect()
    }

    /// Nearest slice boundary, including the offset of a tail that starts mid-block.
    pub(super) fn wave_power(&self, ms: i64) -> f32 {
        const STEP: i64 = BLOCK_MS / SLICES as i64;
        let start = ((ms + STEP / 2) / STEP) as usize;
        let len = (crate::types::Edge::WAVE_MS / STEP) as usize;
        self.wave.get(start..).unwrap_or_default().iter().take(len).copied().fold(0., f32::max)
    }

    pub(super) fn stereo_ends(&self) -> (&[f32], &[f32]) {
        let n = self.stereo.len().min(END_BLOCKS);
        (&self.stereo[..n], &self.stereo[self.stereo.len() - n..])
    }

    /// Ready for the next song, keeping allocations.
    pub fn reset(&mut self) {
        self.k.state = [0.0; 5];
        (self.acc_k, self.acc_raw, self.acc_side, self.n) = (0.0, 0.0, 0.0, 0);
        self.blocks_k.clear();
        self.blocks_raw.clear();
        self.stereo.clear();
        self.wave.clear();
        self.stored = 0.0;
        self.tail.clear();
    }
}

/// Sum of the squares, in eight lanes so it vectorises.
fn sum_of_squares(x: &[f32]) -> f64 {
    let mut lanes = [0f64; 8];
    let (chunks, rest) = x.as_chunks::<8>();
    for c in chunks {
        for (l, v) in lanes.iter_mut().zip(c) {
            *l += *v as f64 * *v as f64;
        }
    }
    rest.iter().map(|v| *v as f64 * *v as f64).sum::<f64>() + lanes.iter().sum::<f64>()
}

fn lufs_of(mean_square: f64) -> f64 {
    if mean_square <= 1e-12 {
        -120.0
    } else {
        -0.691 + 10.0 * mean_square.log10()
    }
}

pub fn db(mean_square: f64) -> f64 {
    10.0 * mean_square.max(1e-12).log10()
}

/// Power for a half-decibel step in an analyzed edge. Both the rhythm
/// reader and the planner visit these levels thousands of times.
pub(super) fn edge_power(level: u8) -> f64 {
    static POWERS: std::sync::LazyLock<[f64; 256]> = std::sync::LazyLock::new(|| std::array::from_fn(|l| 10f64.powf(-0.05 * l as f64)));
    POWERS[usize::from(level)]
}

/// Momentary (400 ms) mean squares, one per 100 ms step: window `j` covers blocks `j..j+4`.
fn momentary(blocks_k: &[f32]) -> impl Iterator<Item = f64> + '_ {
    blocks_k.windows(4.min(blocks_k.len()).max(1)).map(|w| w.iter().map(|v| *v as f64).sum::<f64>() / w.len() as f64)
}

/// Integrated loudness, BS.1770-4 gating (absolute -70 LUFS, relative -10 LU) over 400 ms windows with 75 % overlap.
pub(crate) fn integrated(blocks_k: &[f32]) -> f64 {
    let gated: Vec<f64> = momentary(blocks_k).filter(|ms| lufs_of(*ms) > -70.0).collect();
    if gated.is_empty() {
        return -70.0;
    }
    let rel = lufs_of(gated.iter().sum::<f64>() / gated.len() as f64) - 10.0;
    let (sum, n) = gated.iter().filter(|ms| lufs_of(**ms) > rel).fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n == 0 {
        -70.0
    } else {
        lufs_of(sum / n as f64).max(-70.0)
    }
}

/// First and last audible moment, ms; `(0, 0)` for silence.
pub(crate) fn silence_trim(blocks_raw: &[f32]) -> (i64, i64) {
    let loud = |v: &f32| db(*v as f64) > SILENCE_DB;
    match (blocks_raw.iter().position(loud), blocks_raw.iter().rposition(loud)) {
        (Some(a), Some(b)) => (a as i64 * BLOCK_MS, (b as i64 + 1) * BLOCK_MS),
        _ => (0, 0),
    }
}

/// The last silence of at least `min_ms` inside the music, (start, end) ms: the gap before a hidden track.
pub(crate) fn last_gap(blocks_raw: &[f32], min_ms: i64) -> Option<(i64, i64)> {
    let loud = |v: &f32| db(*v as f64) > SILENCE_DB;
    let (first, last) = (blocks_raw.iter().position(loud)?, blocks_raw.iter().rposition(loud)?);
    let min_blocks = (min_ms / BLOCK_MS).max(1) as usize;
    let mut j = last;
    while j > first {
        if loud(&blocks_raw[j]) {
            j -= 1;
            continue;
        }
        let end = j + 1;
        while j > first && !loud(&blocks_raw[j]) {
            j -= 1;
        }
        if end - (j + 1) >= min_blocks {
            return Some(((j + 1) as i64 * BLOCK_MS, end as i64 * BLOCK_MS));
        }
    }
    None
}

/// Where the music stops cold, ms, before `end_ms`: the end of the last block in its last [`STOP_REACH_MS`] that, and
/// the second up to it, is within [`STOP_LOUD_DB`] of the song's level, after which, past a [`STOP_RING_MS`] ring, the
/// level stays [`STOP_FALL_DB`] under that second for [`STOP_HOLD_MS`] or to the end of the file. None for a song that
/// fades out.
pub(crate) fn cold_stop(blocks_raw: &[f32], end_ms: i64) -> Option<i64> {
    let level = |v: &[f32]| db(v.iter().map(|x| *x as f64).sum::<f64>() / v.len().max(1) as f64);
    let blocks = |ms: i64| (ms / BLOCK_MS) as usize;
    let heard: Vec<f32> = blocks_raw.iter().copied().filter(|v| db(*v as f64) > SILENCE_DB).collect();
    let loud = level(&heard) - STOP_LOUD_DB;
    let second = blocks(1_000);
    let last = blocks_raw[..blocks(end_ms).min(blocks_raw.len())].iter().rposition(|v| db(*v as f64) > SILENCE_DB)?;
    (second..=last).rev().take(blocks(STOP_REACH_MS)).find(|&j| {
        let before = level(&blocks_raw[j + 1 - second..=j]);
        let after = blocks_raw.get(j + 1 + blocks(STOP_RING_MS)..).unwrap_or(&[]);
        let after = &after[..after.len().min(blocks(STOP_HOLD_MS))];
        db(blocks_raw[j] as f64) >= loud && before >= loud && after.iter().all(|v| db(*v as f64) <= before - STOP_FALL_DB)
    })
    .map(|j| (j as i64 + 1) * BLOCK_MS)
}

/// How far back from the end of the music a cold stop is looked for, ms.
const STOP_REACH_MS: i64 = 30_000;
/// The music before a stop is loud: within this of the song's level, dB.
const STOP_LOUD_DB: f64 = 10.0;
/// How far it falls, against the second before, dB,
const STOP_FALL_DB: f64 = 15.0;
/// after a ring this long, ms,
const STOP_RING_MS: i64 = 200;
/// staying down this long, ms.
const STOP_HOLD_MS: i64 = 1_000;

/// The most bars a steady run is counted over: more than any loop.
const STEADY_BARS: i64 = 16;

/// Where the opening is steady enough to loop up to, ms, in bars of `bar` from the bar line `first`: the end of the run
/// of opening bars each within `STEADY_DB` of the others (a loop of them jumps by no more each time round).
pub(crate) fn steady_intro(blocks_raw: &[f32], music: (i64, i64), first: i64, bar: i64) -> i64 {
    let level = |from: i64| {
        let (a, b) = ((from / BLOCK_MS).max(0) as usize, (((from + bar) / BLOCK_MS) as usize).min(blocks_raw.len()));
        db(blocks_raw[a..b.max(a)].iter().map(|v| *v as f64).sum::<f64>() / (b - a).max(1) as f64)
    };
    let (mut lo, mut hi, mut n) = (f64::MAX, f64::MIN, 0);
    for t in (0..).map(|m| first + m * bar).take(STEADY_BARS as usize).filter(|&t| t >= music.0 && t + bar <= music.1) {
        let l = level(t);
        (lo, hi) = (lo.min(l), hi.max(l));
        if hi - lo > STEADY_DB {
            break;
        }
        n += 1;
    }
    first + n * bar
}

/// MixRamp points, ms: centres of the first and last 400 ms windows at or above `lufs + MIXRAMP_DB`.
pub fn mixramp(blocks_k: &[f32], lufs: f64) -> Option<(i64, i64)> {
    let thresh = lufs + MIXRAMP_DB;
    let (mut first, mut last) = (None, None);
    for (j, ms) in momentary(blocks_k).enumerate() {
        if lufs_of(ms) >= thresh {
            first.get_or_insert(j);
            last = Some(j);
        }
    }
    let centre = |j: usize| j as i64 * BLOCK_MS + 2 * BLOCK_MS;
    Some((centre(first?), centre(last?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ebur128::{EbuR128, Mode};

    #[test]
    fn the_last_minute_wraps_in_playback_order() {
        let mut m = Meter::new(1000.0, 0);
        for i in 0..(2 * END_BLOCKS + 17) {
            m.feed(&[i as f32 / 2000.0; 100]);
        }
        m.finish();
        let (head, tail) = m.stereo_ends();
        assert_eq!((head.len(), tail.len()), (END_BLOCKS, END_BLOCKS));
        for (i, &v) in head.iter().chain(tail).enumerate() {
            let step = if i < END_BLOCKS { i } else { i + 17 };
            assert!((v.sqrt() - step as f32 / 2000.0).abs() < 1e-6);
        }
    }

    #[test]
    fn the_tail_ends_on_the_last_sample_even_when_loudness_drops_a_short_block() {
        let mut m = Meter::new(1_000.0, 0);
        for extra in [7, 37, 90] {
            // The mid stays constant. The side changes at 1.1 s
            // and again in the final partial block.
            m.reset();
            for (n, side) in [(1_100, 0.0), (59_900, 0.5), (extra, 0.75)] {
                for chunk in vec![0.25; n].chunks(137) {
                    m.feed_stereo(chunk, &[side; 137][..chunk.len()]);
                }
            }
            m.finish();
            assert_eq!(m.blocks_raw.len(), 610 + usize::from(extra >= 25));
            let (head, tail) = m.stereo_ends();
            let mid = 0.25f32.powi(2);
            let fraction = extra as f32 / 100.0;
            assert_eq!(head[10], mid);
            assert!((tail[0] - (mid + 0.5f32.powi(2) * fraction)).abs() < 1e-6);
            let last = mid + 0.5f32.powi(2) * (1.0 - fraction) + 0.75f32.powi(2) * fraction;
            assert!((tail[END_BLOCKS - 1] - last).abs() < 1e-6);
        }
    }

    #[test]
    fn fractional_block_lengths_do_not_move_attacks_between_blocks() {
        let mut m = Meter::new(11_025.0, 0);
        for _ in 0..10 {
            m.feed(&[0.0; 11_025]);
        }
        m.feed(&[1.0; 1_103]);
        m.finish();
        assert_eq!(m.blocks_raw.len(), 101);
        assert_eq!(&m.blocks_raw[99..], &[0.0, 1.0]);
    }

    fn meter(x: &[f32], rate: f64) -> Meter {
        let mut m = Meter::new(rate, 0);
        x.chunks(1000).for_each(|c| m.feed(c));
        m.finish();
        m
    }

    fn sine(freq: f64, amp: f64, secs: f64, rate: f64) -> Vec<f32> {
        (0..(secs * rate) as usize).map(|i| (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin()) as f32).collect()
    }

    #[test]
    fn integrated_loudness() {
        for rate in [44100.0, 48000.0] {
            let m = meter(&sine(997.0, 1.0, 5.0, rate), rate);
            let l = integrated(&m.blocks_k);
            assert!((l + 3.01).abs() < 0.1, "{rate}: {l}");
        }
        let m = meter(&sine(997.0, 0.1, 5.0, 44100.0), 44100.0);
        assert!((integrated(&m.blocks_k) + 23.01).abs() < 0.1);

        // Integrated matches ebur128.
        let rate = 44100.0;
        let mut steps = sine(440.0, 0.5, 10.0, rate);
        steps.extend(sine(440.0, 0.02, 10.0, rate)); // below the relative gate
        steps.extend(vec![0f32; 44100]); // below the absolute one
        steps.extend(sine(3000.0, 0.2, 7.3, rate));
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..44100 * 30)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f32 / u32::MAX as f32 - 0.5) * (0.05 + 0.4 * ((i as f32 / 44100.0 * 0.3).sin().abs()))
            })
            .collect();
        for (name, x, rate) in [("997 Hz", sine(997.0, 0.3, 5.0, 48000.0), 48000.0), ("steps", steps, rate), ("noise", noise, rate)] {
            let mut r = EbuR128::new(1, rate as u32, Mode::I).unwrap();
            r.add_frames_f32(&x).unwrap();
            let theirs = r.loudness_global().unwrap();
            let ours = integrated(&meter(&x, rate).blocks_k);
            assert!((ours - theirs).abs() < 0.01, "{name}: {ours} against ebur128's {theirs}");
        }
    }

    #[test]
    fn chunks_and_nan_do_not_matter() {
        let rate = 44100.0;
        let x = sine(440.0, 0.5, 3.0, rate);
        let whole = meter(&x, rate);
        let mut m = Meter::new(rate, 0);
        for c in x.chunks(777) {
            m.feed(c);
        }
        m.finish();
        assert_eq!((&m.blocks_k, &m.blocks_raw), (&whole.blocks_k, &whole.blocks_raw));

        let (mut with_nan, mut with_zero) = (x.clone(), x);
        for i in [10_000, 10_001, 50_000] {
            (with_nan[i], with_zero[i]) = (if i == 50_000 { f32::INFINITY } else { f32::NAN }, 0.0);
        }
        let (a, b) = (meter(&with_nan, rate), meter(&with_zero, rate));
        assert_eq!((&a.blocks_k, &a.blocks_raw), (&b.blocks_k, &b.blocks_raw));
    }

    /// 100 ms blocks at `db` each: a level per second, ten blocks to it.
    fn blocks(levels: &[(f64, f64)]) -> Vec<f32> {
        levels.iter().flat_map(|&(secs, db)| std::iter::repeat_n(10f64.powf(db / 10.0) as f32, (secs * 10.0).round() as usize)).collect()
    }

    /// A cold stop is the last moment of loud music before it falls silent, a short ring aside, or the file ends; a
    /// fade-out, an ending already quiet before it stops, a pause the music comes back from and a stop past the end
    /// given are none.
    #[test]
    fn a_cold_stop_is_where_loud_music_falls_silent() {
        let fade: Vec<(f64, f64)> = (0..40).map(|i| (0.1, -8.0 - i as f64)).collect();
        let cases = [
            (vec![(30.0, -8.0), (3.0, -90.0)], 33_000, Some(30_000)),
            (vec![(30.0, -8.0), (0.2, -25.0), (1.0, -45.0), (2.0, -90.0)], 33_200, Some(30_000)),
            (vec![(30.0, -8.0)], 30_000, Some(30_000)),
            ([vec![(30.0, -8.0)], fade.clone(), vec![(2.0, -90.0)]].concat(), 36_000, None),
            (vec![(30.0, -8.0), (5.0, -22.0), (2.0, -90.0)], 35_000, None),
            ([vec![(30.0, -8.0), (0.5, -90.0), (10.0, -8.0)], fade.clone(), vec![(2.0, -90.0)]].concat(), 46_500, None),
            (vec![(30.0, -8.0), (3.0, -90.0)], 20_000, None),
        ];
        for (i, (song, end, want)) in cases.iter().enumerate() {
            assert_eq!(cold_stop(&blocks(song), *end), *want, "case {i}");
        }
    }

    #[test]
    fn a_steady_opening_ends_where_the_level_moves() {
        // Silence, 8 s of intro, a jump of 8 dB, the body; 2 s bars from 1 s.
        let b = blocks(&[(1.0, -90.0), (8.0, -28.0), (100.0, -20.0), (2.0, -90.0)]);
        assert_eq!(steady_intro(&b, silence_trim(&b), 1_000, 2_000), 9_000, "the opening's bars keep together until the jump at 9 s");
        // A bar that swings within itself, the same each time, is steady.
        let swing: Vec<(f64, f64)> = (0..30).flat_map(|_| [(1.2, -12.0), (0.8, -20.0)]).collect();
        let b = blocks(&[vec![(1.0, -90.0)], swing, vec![(2.0, -90.0)]].concat());
        let (s0, s1) = silence_trim(&b);
        assert_eq!(steady_intro(&b, (s0, s1), s0, 2_000), s0 + STEADY_BARS * 2_000);
    }

    #[test]
    fn finds_last_long_gap() {
        let rate = 8000.0;
        let mut x = sine(440.0, 0.5, 10.0, rate);
        x.extend(vec![0f32; (rate * 2.0) as usize]); // a 2 s rest
        x.extend(sine(440.0, 0.5, 5.0, rate));
        x.extend(vec![0f32; (rate * 8.0) as usize]); // an 8 s gap
        x.extend(sine(440.0, 0.5, 3.0, rate));
        x.extend(vec![0f32; (rate * 4.0) as usize]); // trailing silence is not inside the music
        let m = meter(&x, rate);
        assert_eq!(last_gap(&m.blocks_raw, 6000), Some((17_000, 25_000)));
        assert_eq!(last_gap(&m.blocks_raw, 1000), Some((17_000, 25_000)), "the last one, not the first");
        assert_eq!(last_gap(&m.blocks_raw, 9000), None);
        assert_eq!(last_gap(&[], 6000), None);
    }

    #[test]
    fn trims_and_ramps() {
        let rate = 44100.0;
        let mut x = vec![0f32; (rate * 2.0) as usize]; // 2 s of silence
        let fade_in: Vec<f32> = sine(440.0, 0.5, 4.0, rate).iter().enumerate().map(|(i, v)| v * (i as f32 / (rate as f32 * 4.0))).collect();
        x.extend(fade_in); // a 4 s linear fade-in
        x.extend(sine(440.0, 0.5, 20.0, rate));
        x.extend(vec![0f32; (rate * 3.0) as usize]);
        let m = meter(&x, rate);
        let (start, end) = silence_trim(&m.blocks_raw);
        // The ramp crosses -55 dB after 4 s * 10^(-46/20) = 20 ms.
        assert!((2000..=2100).contains(&start), "start {start}");
        assert_eq!(end, 26000);
        let lufs = integrated(&m.blocks_k);
        let (r_in, r_out) = mixramp(&m.blocks_k, lufs).unwrap();
        // -17 dB is 0.56 s into the ramp.
        assert!((2400..=3000).contains(&r_in), "ramp in {r_in}");
        assert!((25700..=26100).contains(&r_out), "ramp out {r_out}");

        // Silence is minus 70 and has no ramp.
        let m = meter(&vec![0.0; 44100 * 3], 44100.0);
        assert_eq!(integrated(&m.blocks_k), -70.0);
        assert_eq!(silence_trim(&m.blocks_raw), (0, 0));
        assert_eq!(mixramp(&m.blocks_k, -70.0), None);
    }

}
