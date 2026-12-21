//! Song-level estimates from the spectrum the analyzer already computes.
//! Native playback collects only the compact input. The analysis worker
//! makes the predictions. On the web the shared worker runs a chunk at
//! a time so the last packet never triggers a full song of inference.

mod network;
mod tracking;

#[cfg(any(test, feature = "neural-beats"))]
pub(super) use {network::rhythm, tracking::second_pass};

use super::mel::Bank;
use super::vocal::{VocalCurve, CURVE_EVERY};

const BANDS: usize = 64;
const VOICE: usize = 0;
const BEAT: usize = 1;
const DOWNBEAT: usize = 2;
const SECTION: usize = 4;
/// Two MiB at most. Very long recordings retain the signal-based analysis.
const LIMIT: usize = 32_768;

pub(super) struct Input {
    filters: Bank<BANDS>,
    frames: Vec<[u8; BANDS]>,
    stream: Option<Box<network::Runner>>,
    count: usize,
    wide: usize,
    fps: f64,
    t0: f64,
}

impl Input {
    pub(super) fn new(rate: f64, n: usize, hop: usize, expected: usize) -> Option<Self> {
        // The training windows are 46 ms at 22.05 kHz. At a different FFT
        // size, or with a substantially narrower band, keep the old estimator.
        if n != 1024 || !(20_000.0..=25_000.0).contains(&rate) {
            return None;
        }
        let streaming = cfg!(target_arch = "wasm32");
        // Grow in powers of two so an underestimated length cannot double
        // a nearly full allocation past LIMIT. Web needs just one chunk.
        let capacity = if streaming { network::CHUNK } else { (expected / 2).min(LIMIT).next_power_of_two() };
        Some(Self {
            filters: Bank::new(rate, n, n / 2),
            frames: Vec::with_capacity(capacity),
            stream: streaming.then(|| Box::new(network::Runner::new(LIMIT))),
            count: 0,
            wide: 0,
            fps: rate / (2 * hop) as f64,
            t0: (2.0 * hop as f64 - n as f64 / 2.0) / rate,
        })
    }

    /// Reuse the bin-power scratch after the last consumer of power.
    pub(super) fn frame(&mut self, power: &mut [f32]) {
        if self.count == LIMIT {
            return;
        }
        for bin in power.iter_mut() {
            *bin = bin.sqrt() * (1.0 / 32.0);
        }
        let mel = self.filters.log_mel(power);
        self.push(mel.map(|v| (v * 24.0).round() as u8));
    }

    fn push(&mut self, frame: [u8; BANDS]) {
        if self.count.is_multiple_of(4) && has_bandwidth(&frame) {
            self.wide += 1;
        }
        self.count += 1;
        self.frames.push(frame);
        if let Some(stream) = &mut self.stream {
            if self.frames.len() == network::CHUNK {
                stream.feed(&self.frames);
                self.frames.clear();
            }
        }
    }

    pub(super) fn take(&mut self) -> Estimates {
        let n = std::mem::take(&mut self.count);
        let wide = std::mem::take(&mut self.wide);
        if n == LIMIT || n < 2 * self.fps as usize || wide < n.div_ceil(4 * 20) {
            if let Some(stream) = &mut self.stream {
                stream.discard();
            }
            self.frames.clear();
            return Estimates::default();
        }
        let mut scores = match &mut self.stream {
            Some(runner) => runner.take(&self.frames),
            None => network::logits(&self.frames),
        };
        self.frames.clear();
        for x in scores.iter_mut().flatten() {
            *x = 1.0 / (1.0 + (-*x).exp());
        }
        Estimates { scores, fps: self.fps, t0: self.t0 }
    }
}

// On band-limited recordings the model can mistake even a single sustained
// tone for singing. Require material above ~4.8 kHz within 35 dB of the
// strongest band for at least 5% of the sampled frames. This also skips silence.
fn has_bandwidth(row: &[u8; BANDS]) -> bool {
    let peak = row.iter().copied().max().unwrap_or(0);
    row[48..].iter().any(|&v| v > peak.saturating_sub(96).max(24))
}

#[derive(Default)]
pub(super) struct Estimates {
    scores: Vec<[f32; network::OUTPUTS]>,
    fps: f64,
    t0: f64,
}

/// A preference between plausible periods. Measure the actual attacks
/// and grid stability on the original envelope.
#[derive(Clone, Copy)]
pub(super) struct Pulse<'a> {
    estimates: &'a Estimates,
    period: f64,
    strength: f64,
}

impl Pulse<'_> {
    pub(super) fn weight(&self, period: f64) -> f64 {
        let distance = (period / self.period - 1.0).abs();
        1.0 + self.strength * (1.0 - (distance - 0.04).max(0.0) / 0.10).max(0.0)
    }

    pub(super) fn accent(&self, t: f64) -> f32 {
        let at = self.estimates.index(t);
        let p = self.estimates.scores.get(at).map_or(0.0, |row| row[BEAT]);
        self.strength as f32 * p
    }
}

impl Estimates {
    fn index(&self, t: f64) -> usize {
        (((t - self.t0) * self.fps).round() as usize).min(self.scores.len())
    }

    pub(super) fn pulse(&self, from: f64, to: f64) -> Option<Pulse<'_>> {
        let rows = self.scores.get(self.index(from)..self.index(to))?;
        let mut previous = None;
        let mut gaps = Vec::new();
        for (i, window) in rows.windows(7).enumerate() {
            let p = window[3][BEAT];
            if p < 0.5 || window[..3].iter().any(|r| r[BEAT] >= p) || window[4..].iter().any(|r| r[BEAT] > p) {
                continue;
            }
            if let Some(last) = previous {
                gaps.push((i - last) as f64 / self.fps);
            }
            previous = Some(i);
        }
        if gaps.len() < 8 {
            return None;
        }
        let mid = gaps.len() / 2;
        let period = *gaps.select_nth_unstable_by(mid, f64::total_cmp).1;
        let coverage = period * gaps.len() as f64 / (to - from);
        if !(0.25..=1.5).contains(&period) || !(0.45..=1.45).contains(&coverage) {
            return None;
        }
        let regular = gaps.iter().filter(|&&gap| (gap / period - 1.0).abs() <= 0.15).count() as f64 / gaps.len() as f64;
        let strength = ((regular - 0.5) / 0.35).clamp(0.0, 1.0);
        (strength > 0.0).then_some(Pulse { estimates: self, period, strength })
    }

    fn around(&self, t: f64) -> &[[f32; network::OUTPUTS]] {
        let at = self.index(t);
        &self.scores[at.saturating_sub(2)..(at + 3).min(self.scores.len())]
    }

    /// Require support for the beat itself before giving a bar accent a vote.
    pub(super) fn bar_accent(&self, t: f64) -> f64 {
        let accent = self.around(t).iter().map(|r| r[BEAT] * r[DOWNBEAT]).fold(0.0, f32::max);
        4.0 * accent as f64
    }

    /// Prefer a meter only if the beats agree with the tracker and
    /// the first beat of the bar stands out across several measures.
    pub(super) fn meter(&self, beats: &[f64]) -> Option<i64> {
        if self.scores.is_empty() || beats.len() < 16 {
            return None;
        }
        let mut three = [0.; 3];
        let mut four = [0.; 4];
        let mut hits = 0;
        for (i, &t) in beats.iter().enumerate() {
            hits += usize::from(self.around(t).iter().any(|r| r[BEAT] >= 0.5));
            let accent = self.bar_accent(t);
            three[i % 3] += accent;
            four[i % 4] += accent;
        }
        if hits * 20 < beats.len() * 13 {
            return None;
        }
        // The two strong accents must alternate with two distinctly
        // weaker beats. One strong kick per four beats is not enough.
        let average = |sum: &mut [f64]| {
            let m = sum.len();
            for (i, x) in sum.iter_mut().enumerate() {
                *x /= (beats.len() - i).div_ceil(m) as f64;
            }
        };
        average(&mut three);
        average(&mut four);
        for i in 0..2 {
            let on = four[i].min(four[i + 2]);
            let off = four[1 - i].max(four[3 - i]);
            if on > 2.56 && on - off > 2.24 {
                return Some(2);
            }
        }
        let margin = |sum: &mut [f64]| {
            sum.sort_unstable_by(|a, b| b.total_cmp(a));
            sum[0] - sum[1]
        };
        let gap = margin(&mut three) - margin(&mut four);
        (gap.abs() > 0.6).then_some(if gap > 0.0 { 3 } else { 4 })
    }

    /// A singer can hold a note while the pitch and timbre barely move.
    /// Count only the frames with clear evidence, including partial bars.
    pub(super) fn sung_share(&self, start: f64, end: f64) -> f32 {
        let rows = &self.scores[self.index(start)..self.index(end)];
        rows.iter().filter(|row| row[VOICE] >= 0.6).count() as f32 / rows.len().max(1) as f32
    }

    // A soft first verse can have much weaker vocal scores than the
    // chorus. Only search where the articulation detector heard it,
    // and require both a new voice in the center and sustained motion.
    pub(super) fn first_phrase(&self, f: &super::Features, earlier: f64, first: f64) -> f64 {
        if first - earlier < 3.0 || self.scores.is_empty() {
            return first;
        }
        let rate = f.fps / CURVE_EVERY as f64;
        let t0 = f.t0 + (CURVE_EVERY - 1) as f64 / (2.0 * f.fps);
        let n = rate.round().max(1.0) as usize;
        let start = (((earlier - t0) * rate).round() as usize).max(n);
        let end = (((first - t0) * rate).round() as usize).min(f.voice_loudness.len().min(f.voice.len()).saturating_sub(n));
        let average = |x: &[f32]| x.iter().sum::<f32>() / n as f32;
        for i in (start..end).step_by((n / 4).max(1)) {
            let db = average(&f.voice_loudness[i..i + n]);
            if db < -40.0 || db - average(&f.voice_loudness[i - n..i]) < 8.0
                || average(&f.voice[i..i + n]) < super::SUNG_FLOOR {
                continue;
            }
            let t = t0 + i as f64 / rate;
            let rows = &self.scores[self.index(t)..self.index(t + 1.0)];
            if !rows.is_empty() && mean_voice(rows) >= 0.04 {
                return (t - super::WORD_S).max(earlier);
            }
        }
        first
    }

    /// A verse can start on the same chord and at the same level as the
    /// preceding phrase. A section cue can reinforce a small change in
    /// the sound. A repeated loop alone should never invent one.
    pub(super) fn change(&self, t: f64, measured: f32) -> f32 {
        if measured < 0.05 { return measured; }
        let close = &self.scores[self.index(t - 0.18)..self.index(t + 0.18)];
        let peak = close.iter().map(|row| row[SECTION]).fold(0.0, f32::max);
        measured + 0.5 * (1.0 - measured) * peak
    }

    // A single guitar attack can score as high as a sung syllable. Require
    // a full second of consistent evidence before changing either estimate.
    fn singing(&self, rows: &[[f32; network::OUTPUTS]]) -> bool {
        let second = self.fps.round() as usize;
        second > 0 && rows.windows(second).step_by((second / 10).max(1)).any(|s| mean_voice(s) >= 0.85)
    }

    /// Require sustained evidence to overrule the articulation detector.
    /// Once the song is known to have vocals, protect quieter pickups and
    /// releases too. Never search across the silence before a hidden track.
    pub(super) fn vocals(&self, song: (f64, f64), measured: Option<(f64, f64)>) -> Option<(f64, f64)> {
        let start = self.index(song.0);
        let end = self.index(song.1);
        let Some(rows) = self.scores.get(start..end).filter(|r| self.singing(r)) else {
            return measured;
        };
        let step = (self.fps / 10.0).round() as usize;
        let mut profile: Vec<_> = (0..rows.len()).step_by(step)
            .map(|i| mean_voice(&rows[i.saturating_sub(6)..(i + 7).min(rows.len())])).collect();
        let dt = step as f64 / self.fps;
        let t0 = self.t0 + start as f64 / self.fps;
        let mut from = (t0 + (voice_edge(&profile) as f64 - 2.0) * dt).max(song.0);
        profile.reverse();
        let mut to = (t0 + (profile.len() + 1 - voice_edge(&profile)) as f64 * dt).min(song.1);
        if let Some((a, b)) = measured {
            // A quiet reply or harmony can be inaudible to the separator
            // used to train the model. Never trim away such a release.
            if from - a < 3.0 { from = from.min(a); }
            to = to.max(b);
        }
        (from < to).then_some((from, to))
    }

    /// Keep the fast changes in pitch and timbre that distinguish syllables
    /// inside a sung phrase. The loudness channel remains an independent cue.
    pub(super) fn color_voice(&self, curve: &mut VocalCurve) {
        if curve.level.is_empty() || !self.singing(&self.scores) {
            return;
        }
        let mean = curve.level.iter().map(|&x| x as f32).sum::<f32>() / curve.level.len() as f32;
        if mean == 0.0 {
            return;
        }
        for (i, level) in curve.level.iter_mut().enumerate() {
            // Voice samples are centered on groups of five analysis hops.
            // Network frames land on hops 1, 3, 5, ... (zero-based).
            let at = (i * CURVE_EVERY + CURVE_EVERY / 2) / 2;
            if let Some(row) = self.scores.get(at) {
                let movement = *level as f32;
                // A rising cymbal can swell into a phrase before any
                // syllable. Let articulation control most of its level.
                let phrase = 150.0 * row[VOICE] * (0.25 + 0.75 * movement / mean);
                *level = (0.3 * movement + 0.7 * phrase).round() as u8;
            }
        }
    }
}

fn mean_voice(rows: &[[f32; network::OUTPUTS]]) -> f32 {
    rows.iter().map(|r| r[VOICE]).sum::<f32>() / rows.len() as f32
}

/// Search inward to the first clear phrase, then back up over soft words
/// within three seconds of it. Follow the last syllable into its decay.
fn voice_edge(profile: &[f32]) -> usize {
    let anchor = profile.iter().position(|&x| x >= 0.45).unwrap_or(0);
    let mut at = (anchor.saturating_sub(32)..=anchor).find(|&i| profile[i] >= 0.30).unwrap_or(anchor);
    for _ in 0..8 {
        if at == 0 || profile[at - 1] < 0.15 { break; }
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Estimates {
        Estimates { scores: vec![[0.0; network::OUTPUTS]; 40 * 30], fps: 40.0, t0: 0.0 }
    }

    #[test]
    fn unsupported_or_incomplete_audio_keeps_the_measured_span() {
        assert!(Input::new(16_000.0, 1024, 186, 300).is_none());
        assert!(Input::new(22_050.0, 2048, 256, 300).is_none());
        let mut input = Input::new(22_050.0, 1024, 256, 300).unwrap();
        let measured = Some((2.0, 9.0));
        for n in [0, 20, LIMIT] {
            for _ in 0..n {
                input.push([120; BANDS]);
            }
            assert_eq!(input.take().vocals((0.0, 10.0), measured), measured);
        }
        let mut tone = [0; BANDS];
        tone[10] = 180;
        for i in 0..400 {
            tone[52] = if i == 52 { 125 } else { 0 };
            input.push(tone);
        }
        assert!(input.take().scores.is_empty(), "a spike does not establish bandwidth");
        assert!(has_bandwidth(&[100; BANDS]));
    }

    #[test]
    fn streaming_forgets_rejected_audio_and_keeps_only_pending_frames() {
        let mut input = Input::new(22_050.0, 1024, 256, 300).unwrap();
        let mut streamed = Input::new(22_050.0, 1024, 256, 300).unwrap();
        streamed.stream = Some(Box::new(network::Runner::new(800)));
        streamed.frames = Vec::with_capacity(network::CHUNK);
        for i in 0..517 {
            let mut tone = [0; BANDS];
            tone[i % 12] = 140;
            streamed.push(tone);
        }
        assert!(streamed.take().scores.is_empty());
        for n in [599, 800, 95] {
            for i in 0..n {
                let frame = std::array::from_fn(|b| (60 + (i + b * 3) % 70) as u8);
                input.push(frame);
                streamed.push(frame);
            }
            assert_eq!(streamed.frames.len(), n % network::CHUNK);
            let expected = input.take().scores;
            assert_eq!(expected.len(), n);
            assert_eq!(streamed.take().scores, expected);
            assert_eq!(streamed.frames.capacity(), network::CHUNK);
        }
    }

    #[test]
    fn sustained_singing_protects_a_quiet_pickup_and_stops_before_a_hidden_track() {
        let mut e = song();
        let song = (0.0, 20.0);
        e.scores[80][VOICE] = 1.0;
        e.scores[1000..].fill([1.0; network::OUTPUTS]);
        assert_eq!(e.vocals(song, None), None);
        assert_eq!(e.vocals(song, Some((1.0, 19.0))), Some((1.0, 19.0)));
        e.scores[320..340].fill([0.38; network::OUTPUTS]);
        e.scores[400..600].fill([0.92; network::OUTPUTS]);
        let (a, b) = e.vocals(song, None).unwrap();
        assert!((7.5..8.0).contains(&a) && (15.0..15.6).contains(&b), "{a}..{b}");
        assert_eq!(e.vocals(song, Some((6.0, 16.0))), Some((6.0, 16.0)));
        assert_eq!(e.vocals(song, Some((1.0, 19.0))), Some((a, 19.0)));
    }

    #[test]
    fn an_uncertain_voice_needs_articulation() {
        let mut e = song();
        e.scores[200..400].fill([0.73; network::OUTPUTS]);
        assert!(e.vocals((0.0, 30.0), None).is_none());
        assert_eq!(e.vocals((0.0, 30.0), Some((4.0, 12.0))), Some((4.0, 12.0)));
    }

    #[test]
    fn a_held_note_counts_only_for_its_part_of_the_bar() {
        let mut e = song();
        e.scores[40..100].fill([0.95; network::OUTPUTS]);
        assert_eq!(e.sung_share(0.0, 2.0), 0.5);
        assert_eq!(e.sung_share(2.0, 4.0), 0.25);
        assert_eq!(e.sung_share(30.0, 32.0), 0.0);
        assert_eq!(Estimates::default().sung_share(0.0, 2.0), 0.0);
    }

    #[test]
    fn a_section_cue_belongs_to_the_nearest_bar_and_cannot_erase_a_change() {
        let mut e = song();
        e.scores[80][SECTION] = 0.9;
        assert_eq!(e.change(2.1, 0.02), 0.02);
        assert!(e.change(2.1, 0.1) > 0.4);
        assert_eq!(e.change(2.0, 1.0), 1.0);
        assert_eq!(e.change(2.4, 0.15), 0.15);
        assert_eq!(Estimates::default().change(2.0, 0.15), 0.15);
    }

    #[test]
    fn sparse_or_erratic_peaks_cannot_steer_the_grid() {
        let mut e = song();
        for i in (0..200).step_by(20) {
            e.scores[i][BEAT] = 0.9;
        }
        assert!(e.pulse(0.0, 30.0).is_none());
        for i in (200..1190).step_by(40) {
            e.scores[i][BEAT] = 0.9;
            e.scores[i + 10][BEAT] = 0.9;
        }
        assert!(e.pulse(5.0, 30.0).is_none());
        let mut e = song();
        for i in (0..1200).step_by(20) {
            e.scores[i][BEAT] = 0.9;
        }
        let hint = e.pulse(0.0, 30.0).unwrap();
        assert!(hint.weight(0.5) > hint.weight(1.0));
        assert!(hint.accent(1.0) > hint.accent(1.25));
        // Even a perfectly regular prediction cannot create a beat on silence.
        let grid = super::super::tempo::estimate_with(&[0.0; 2400], 80.0, 0.0, Some(hint));
        assert_eq!((grid.bpm, grid.confidence), (0.0, 0.0));
    }

    #[test]
    fn meter_needs_stable_bar_accents_and_the_same_beat_as_the_tracker() {
        let beats: Vec<f64> = (0..48).map(|i| i as f64 * 0.5).collect();
        let mut e = song();
        for m in [2, 3, 4] {
            for i in 0..beats.len() {
                e.scores[i * 20][BEAT] = 0.9;
                e.scores[i * 20][DOWNBEAT] = if i % m == 1 { 0.9 } else { 0.1 };
            }
            assert_eq!(e.meter(&beats), Some(m as i64));
            assert_eq!(e.meter(&beats[..15]), None);
            // Downbeats alone cannot decide the meter of a conflicting pulse.
            for i in 0..beats.len() {
                if i % m != 1 {
                    e.scores[i * 20][BEAT] = 0.;
                }
            }
            assert_eq!(e.meter(&beats), None);
        }
        e.scores.fill([0.9; network::OUTPUTS]);
        assert_eq!(e.meter(&beats), None);
    }

    #[test]
    fn a_backbeat_halfway_through_a_bar_does_not_halve_the_meter() {
        let beats: Vec<f64> = (0..48).map(|i| i as f64 * 0.5).collect();
        let mut e = song();
        for i in 0..beats.len() {
            e.scores[i * 20][BEAT] = 0.94;
            e.scores[i * 20][DOWNBEAT] = [0.97, 0.04, 0.59, 0.07][i % 4];
        }
        assert_eq!(e.meter(&beats), Some(4));
    }

    #[test]
    fn bar_votes_need_a_beat_near_the_grid_line() {
        let mut e = song();
        e.scores[40][DOWNBEAT] = 0.97;
        assert_eq!(e.bar_accent(1.0), 0.0);
        e.scores[40][BEAT] = 0.9;
        assert!(e.bar_accent(1.04) > 3.0);
        assert_eq!(e.bar_accent(1.15), 0.0);
    }
}
