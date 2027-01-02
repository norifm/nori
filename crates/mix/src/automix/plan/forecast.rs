//! Short-term level estimates for choosing how to hand over a phrase.
//! These use stored track analysis and run only while planning.

use super::edge_power;
use crate::automix::mixer::{balance_pad, balance_pickup, bass_shares, deck_gains, deck_source_ms, loud_shares, opening, outgoing_fader, raised_cos, ramp_db, songs_up};
use crate::types::{Edge, TrackAnalysis, TransitionPlan};

const STEP: i64 = Edge::LEVEL_MS;
const SIDE: usize = 12;

/// Relative dB within the same passage. A clear step can be intentional.
/// A hole followed immediately by a jump is more exposed.
#[derive(Default)]
pub(super) struct Shape {
    pub(super) preview: f64,
    pub(super) bright: f64,
    pub(super) step: f64,
    bend: f64,
    pub(super) dip: f64,
    pub(super) peak: f64,
}

impl Shape {
    pub(super) fn cost(&self) -> f64 {
        self.step + 0.5 * self.bend + self.dip + self.peak
    }

    fn measure(&mut self, power: [f64; 2 * SIDE], weight: f64) {
        let db = |s: &[f64]| 10.0 * (s.iter().sum::<f64>() / s.len() as f64).max(1e-10).log10();
        let before = db(&power[..5]);
        let after = db(&power[2 * SIDE - 5..]);
        let floor = before.min(after);
        let top = before.max(after);
        // Adjacent 400 ms windows at 200 ms intervals. Ignore changes
        // deep in a rest and leave room for the beat itself.
        for w in power[3..2 * SIDE - 3].windows(6) {
            let [l, mid, r] = [0, 2, 4].map(|i| db(&w[i..i + 2]).max(top - 18.0));
            self.step = self.step.max(weight * ((l - mid).abs().max((mid - r).abs()) - 2.0));
            self.bend = self.bend.max(weight * ((l - 2.0 * mid + r).abs() - 3.0));
            self.dip = self.dip.max(weight * (floor - mid - 1.0));
            self.peak = self.peak.max(weight * (mid - top - 1.0));
        }
    }
}

/// Bass, midrange and treble power. Missing measurements are unknown,
/// never a silent pickup.
fn bands(edge: &Edge, from: i64, ms: i64) -> Option<[f64; 3]> {
    let i = usize::try_from((ms - from).div_euclid(STEP)).ok()?;
    let bass = match *edge.bass_percent.get(i)? { n @ 0..=100 => f64::from(n) * 0.01, _ => 0.0 };
    Some([edge_power(*edge.levels.get(i)?) * bass, edge_power(*edge.mids.get(i)?), edge_power(*edge.highs.get(i)?)])
}

/// Do both riffs crest together? Require two full seconds above the
/// approach and the phrase that follows, so a strong first kick by
/// itself doesn't make us pull the band down early.
pub(super) fn swells(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64) -> bool {
    let Some([level, ..]) = passage::<45>(m, a, b, at - 15 * STEP, None) else { return false };
    let mean = |part: &[f64]| part.iter().sum::<f64>() / part.len() as f64;
    let shoulders = mean(&level[..11]).max(mean(&level[35..]));
    let crest = &level[15..25];
    let rise = mean(crest);
    // Both seconds must stay up, with no single stroke accounting
    // for half the energy. Look for half a dB over the surrounding
    // music and 1.5 dB over the same riff after the lift releases.
    mean(&crest[..5]) > shoulders && mean(&crest[5..]) > shoulders
        && crest.iter().all(|&x| x < 5.0 * rise)
        && rise > 1.12 * shoulders && rise > 1.4 * mean(&level[30..40])
}

/// A quiet introduction can be much quieter than the outgoing
/// song for an entire phrase. A dip between two louder passages
/// misses that case. Measure how fast the faders get us there.
#[derive(Default)]
pub(super) struct Descent {
    pub(super) fall: f64,
    pub(super) step: f64,
    pub(super) rise: f64,
    pub(super) peak: f64,
}

pub(super) fn descent(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64) -> Option<Descent> {
    let [level, ..] = passage::<35>(m, a, b, at - 25 * STEP, None)?;
    let floor = f64::from(a.lufs.min(b.lufs)) - 24.0;
    let db = |s: &[f64]| (10.0 * (s.iter().sum::<f64>() / s.len() as f64).log10()).max(floor);
    let mut result = Descent { peak: floor, ..Descent::default() };
    for window in level.windows(8) {
        result.fall = result.fall.max(db(&window[..4]) - db(&window[4..]));
    }
    for window in level.windows(4) {
        let (left, right) = window.split_at(2);
        let step = db(right) - db(left);
        result.step = result.step.max(-step);
        result.rise = result.rise.max(step);
        result.peak = result.peak.max(db(right));
    }
    Some(result)
}

/// What a level still counts for a step later: the mixer's two second
/// release at the resolution of the recorded levels.
pub(super) const RELEASE: f64 = 0.9;

/// Momentary headroom, above the bass where that changes hands.
#[derive(Default)]
struct Balance {
    held: [f64; 2],
}

impl Balance {
    fn shares(&mut self, m: &TransitionPlan, bands: [[f64; 3]; 2], trims: [f64; 2]) -> (f64, f64) {
        let pickup = balance_pickup(m);
        let pad = balance_pad(m);
        if !pickup && !pad && !m.kind.beat_matched() { return (1.0, 1.0); }
        for (prev, [bass, mid, high]) in self.held.iter_mut().zip(bands) {
            let level = if pad { bass + mid + high } else { mid + high };
            *prev = level.max(RELEASE * *prev);
        }
        loud_shares(self.held[0] * trims[0].powi(2), self.held[1] * trims[1].powi(2), pickup)
    }
}

/// Estimate the power in the speakers, middle and top of each 200 ms
/// block. Use the same song clocks and fader rides as playback. This
/// only runs on a selected transition, off the audio thread.
fn passage<const N: usize>(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, start: i64, hand: Option<i64>) -> Option<[[f64; N]; 4]> {
    monitor(m, a, b, start, hand, 1.0)
}

/// The final plan still refers to the original analyses. With external
/// leveling, scale the incoming power before estimating the deck balance.
pub(super) fn monitor<const N: usize>(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, start: i64, hand: Option<i64>, incoming: f64) -> Option<[[f64; N]; 4]> {
    let mut power = [[0.0; N]; 4];
    fill_power(m, a, b, start, hand, incoming, power.each_mut().map(|band| &mut band[..]))?;
    Some(power)
}

// Keep the buffers on the stack, but compile the forecast only once for all the window lengths.
fn fill_power(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, start: i64, hand: Option<i64>, incoming: f64, power: [&mut [f64]; 4]) -> Option<()> {
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let from = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    let gains = deck_gains(m);
    let outgoing = outgoing_fader(m);
    // A kick in the last few ms of a block can make the pickup
    // look 20 dB louder. On a sharp attack, carry the preceding
    // block up to the cue. Leave an ongoing riff on its own clock.
    let attack = hand.and_then(|at| {
        let hit = deck_source_ms(m, true, at as f64)?.round() as i64;
        let i = usize::try_from(hit / STEP).ok()?;
        let before = *head.levels.get(i.checked_sub(1)?)?;
        let here = *head.levels.get(i)?;
        (before.saturating_sub(here) >= 12).then_some((at, hit - hit.rem_euclid(STEP)))
    });
    let mut wet = [0.0; 3];
    let mut balance = Balance::default();
    let decay = m.reverb.map_or(0.0, |r| 10f64.powf(-6.0 * STEP as f64 / (1000.0 * f64::from(r.decay_s))));
    for i in 0..power[0].len() {
        let t = start + i as i64 * STEP + STEP / 2;
        let out = outgoing(t as f64);
        let old = if out > 0.0 {
            let time = if t < 0 { Some((m.out_start_ms + t) as f64) } else { deck_source_ms(m, false, t as f64) };
            match time {
                Some(ms) => bands(tail, from, ms.round() as i64)?,
                None => [0.0; 3], // The brake has stopped.
            }
        } else { [0.0; 3] };
        let new = if t >= m.in_delay_ms {
            let mut ms = deck_source_ms(m, true, t as f64)?.round() as i64;
            if attack.is_some_and(|(at, block)| t < at && ms >= block) {
                ms -= STEP;
            }
            bands(head, 0, ms)?.map(|x| x * incoming)
        } else { [0.0; 3] };
        let progress = |start: i64, end: i64| ((t - start) as f64 / (end - start).max(1) as f64).clamp(0.0, 1.0);
        let (x, y) = gains(t as f64);
        let inc = opening(m.fade_curve, progress(m.in_fade_start_ms, m.in_fade_end_ms), m.opening);
        let (l, r) = balance.shares(m, [old, new], [x / out.max(1e-6), y / inc.max(1e-6)]);
        let held = 1.0 / songs_up((out * out, l), (inc * inc, r));
        let mut left = [x * x * held; 3];
        let mut right = [y * y * held; 3];
        if let Some(s) = m.bass_swap {
            let (own_out, own_in) = bass_shares(out, inc, raised_cos(progress(s.at_ms, s.at_ms + s.len_ms)));
            let lows = out * out * own_out + inc * inc * own_in;
            // Like the mixer, leave the incoming bass down with a dB ramp.
            let scale = if lows > 0.0 && ramp_db(m.opening).is_none() { (out * out + inc * inc).min(1.0) / lows } else { 1.0 };
            left[0] = x * x * own_out * scale;
            right[0] = y * y * own_in * scale;
        }
        let hz = |s: crate::types::Sweep| f64::from(s.from_hz) * f64::from(s.to_hz / s.from_hz).powf(progress(s.start_ms, s.end_ms));
        if let Some(s) = m.low_pass { left[2] /= 1.0 + (5_500.0 / hz(s)).powi(4); }
        if let Some(s) = m.high_pass { left[0] /= 1.0 + (hz(s) / 80.0).powi(4); }
        if let Some(s) = m.in_low_pass { right[2] /= 1.0 + (5_500.0 / hz(s)).powi(4); }
        if let Some(s) = m.in_high_pass { right[0] /= 1.0 + (hz(s) / 80.0).powi(4); }
        if let Some(h) = m.highs_in {
            right[2] *= 10f64.powf(0.1 * f64::from(h.db) * (1.0 - progress(h.at_ms, h.at_ms + h.len_ms)));
        }
        for (deck, eq, opening) in [(&mut left, m.out_eq, false), (&mut right, m.in_eq, true)] {
            let Some(eq) = eq else { continue };
            for (p, band) in deck.iter_mut().zip(eq.bands()) {
                if let Some(band) = band {
                    let x = progress(band.window.start_ms, band.window.end_ms);
                    let x = if opening { 1.0 - x } else { x };
                    *p *= 10f64.powf(0.1 * f64::from(band.db) * x * x * (3.0 - 2.0 * x));
                }
            }
        }
        let mut mix = [0.0; 3];
        for k in 0..3 {
            let dry = old[k] * left[k];
            if let Some(r) = m.reverb.filter(|_| k != 0) {
                let send = if (r.send.start_ms..r.send.end_ms).contains(&t) { dry * 10f64.powf(0.1 * f64::from(r.wet_db)) } else { 0.0 };
                wet[k] = decay * wet[k] + (1.0 - decay) * send;
            }
            mix[k] = dry + new[k] * right[k] + 0.48 * wet[k];
        }
        // Lows carry less perceived weight than the upper bands.
        let [bass, mid, high] = mix;
        power[0][i] = 0.6 * bass + mid + 2.0 * high;
        power[1][i] = mid;
        power[2][i] = high;
        power[3][i] = new[1] * right[1] + 2.0 * new[2] * right[2];
    }
    Some(())
}

/// How far the incoming midrange sits below the outgoing part
/// during the first second of a line. A quiet word with nothing
/// behind it still needs enough level to be heard.
pub(super) fn masked(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, word: i64) -> Option<f64> {
    let [level, _, _, incoming] = passage::<5>(m, a, b, m.in_delay_ms + word, None)?;
    let floor = 10f64.powf((f64::from(b.lufs) - 12.0) / 10.0);
    let heard = incoming.iter().sum::<f64>();
    let backing = level.iter().sum::<f64>() - heard;
    (heard > 0.0).then(|| 10.0 * (backing.max(5.0 * floor) / heard).log10())
}

/// How far the first two 400 ms windows both rise above the prior
/// 800 ms. Preserve a solitary kick and the pulse of a bass-only
/// entrance. Compare what reaches the mix after trim and bass exchange.
pub(super) fn impact(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64) -> Option<f64> {
    let [level, _, _, incoming] = passage::<8>(m, a, b, at - 4 * STEP, None)?;
    let db = |s: &[f64]| 10.0 * (s.iter().sum::<f64>() / s.len() as f64).max(1e-10).log10();
    let step = db(&level[4..6]).min(db(&level[6..])) - db(&level[..4]);
    let upper = db(&incoming[4..]) - db(&level[4..]);
    // The greater the change of level, the less of a full band it
    // takes to make the entrance sound abrupt.
    if step < 5.0 || upper < -10.0 || step + upper < -1.0 { return None; }
    Some(step)
}

pub(super) fn forecast(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64) -> Option<Shape> {
    at_gain(m, a, b, at, 1.0)
}

pub(super) fn at_gain(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, power: f64) -> Option<Shape> {
    let [level, mid, high, incoming] = monitor::<{ 2 * SIDE }>(m, a, b, at - SIDE as i64 * STEP, Some(at), power)?;
    // Both halves of the incoming phrase must stay brighter than
    // the approach. A single cymbal is a musical accent.
    let rise = |power: &[f64]| {
        let db = |s: &[f64]| 10.0 * s.iter().sum::<f64>().max(1e-10).log10();
        let before = db(&power[SIDE - 2..SIDE]);
        db(&power[SIDE..SIDE + 2]).min(db(&power[SIDE + 2..SIDE + 4])) - before
    };
    let mut result = Shape { bright: rise(&high) - rise(&level).max(0.0), ..Shape::default() };
    for (band, weight) in [(level, 1.0), (mid, 0.8), (high, 0.5)] { result.measure(band, weight); }
    // Fraction of the preceding second with an audible incoming part.
    // Half credit 10 dB below the incumbent, none for silent blocks.
    let floor = 10f64.powf((f64::from(a.lufs) - 24.0) / 10.0);
    for i in SIDE - 5..SIDE {
        let outgoing = mid[i] + 2.0 * high[i] - incoming[i];
        result.preview += 0.2 * incoming[i] / (incoming[i] + (0.1 * outgoing).max(floor));
    }
    Some(result)
}
