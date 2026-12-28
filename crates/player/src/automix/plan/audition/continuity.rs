//! Try moving the rhythm and the foreground separately. Estimate how
//! much each deck contributes under both sets of controls. A smooth
//! sum can hide a hole in the kicks or an inaudible first line.

use super::{Records, STEP, db, moves, step, takeover};
use super::super::{MAX_SKIP_MS, bridge::Levels, ear::VOICE, sings_before, warp};
use crate::types::{BandMove, DeckEq, FaderRide, TrackAnalysis, TransitionPlan, Window};

struct Passage {
    weight: f64,
    peak: f64,
    change: f64,
    presence: f64,
}

impl Records<'_> {
    fn passage(&self, m: &TransitionPlan, at: i64, early: bool) -> Option<Passage> {
        let [power, mid, high, lead] = self.listen::<60>(m, at - 5_000)?;
        let mut bass = [0.0; 60];
        let mut upper = [0.0; 60];
        for i in 0..60 {
            upper[i] = mid[i] + 2.0 * high[i];
            bass[i] = (power[i] - upper[i]).max(0.0);
        }
        // Give every beat a vote. A loud first beat cannot make up
        // for losing the pulse on the next three. Keep a floor so
        // a single rest cannot decide the entire comparison.
        let mean = |p: &[f64]| p.windows(3).map(|w| db(w).max(f64::from(self.a.lufs) - 24.0)).sum::<f64>() / (p.len() - 2) as f64;
        let weight = mean(&bass[23..50]) - mean(&bass[..15]);
        let peak = power.windows(4).map(db).fold(f64::NEG_INFINITY, f64::max);
        // A voice already in the mix can be masked until the drop.
        // Measure the pickup itself before the solo beat biases the result.
        let focus = if early { 6..16 } else { 18..35 };
        let presence = mean(&lead[focus.clone()]) - mean(&upper[focus]);
        Some(Passage { weight, peak, change: step(&power), presence })
    }
}

/// A quiet repeated figure can start one phrase later in the file
/// without losing the figure. Require the bars to agree on their
/// harmony, timbre, timing, level, bass and pulse, with no lead.
fn repeat(b: &TrackAnalysis, cue: i64) -> Option<i64> {
    let first = b.intro_bars.iter().position(|x| x.start_ms.abs_diff(cue) < 80)?;
    let bars = b.intro_bars.get(first..first + 8)?;
    let span = bars[4].start_ms - bars[0].start_ms;
    if !(4_000..=12_000).contains(&span) || cue + span - b.silence_start_ms > MAX_SKIP_MS
        || bars[..4].iter().zip(&bars[4..]).any(|(x, y)| {
            !x.repeat4.is_some_and(|score| score >= 0.9)
                || (y.start_ms - x.start_ms).abs_diff(span) > 50 || x.level_db > -8.0
                || (x.level_db - y.level_db).abs() > 2.0 || (x.low_db - y.low_db).abs() > 3.0
                || (x.pulse - y.pulse).abs() > 0.15 || x.voice.max(y.voice) > 0.15
        }) { return None; }
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    for t in (cue..cue + span).step_by(STEP as usize) {
        if voice.db(t, 1)? > b.lufs - 16.0 { return None; }
    }
    Some(span)
}

/// If the incoming bass alternates strong bars and rests, the old
/// kick can carry those rests. Start the new figure earlier against
/// the same outgoing phrase and let both rhythms meet across a cycle.
fn through_rests(m: &TransitionPlan, r: &Records, hit: i64, beat: i64) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let ride = m.fader_ride?;
    if m.bend.is_none() || !m.in_rates.is_empty() || !m.out_rates.is_empty() || m.out_tail.is_some()
        || m.in_key.is_some() || m.low_pass.is_some() || m.high_pass.is_some() || m.out_eq.is_some()
        || m.noise.is_some() || m.in_delay_ms != 0 || !m.keep_pitch || m.out_fade_start_ms < hit - 6 * beat
        || a.outro_stability < 0.9 || b.intro_stability < 0.9 || ride.db < 0.0 || ride.db > 3.0 { return None; }
    let advance = repeat(b, m.in_start_ms)?;
    let mut next = m.clone();
    next.in_start_ms += advance;
    let end = next.in_start_ms + next.in_song_ms(m.duration_ms as f64).ceil() as i64;
    if end > b.duration_ms / 2 || sings_before(b, end as f64)
        || moves::lead_from(b, m.in_start_ms).is_some_and(|t| t < end) { return None; }
    let entry = b.intro_bars.windows(5).find(|bars| {
        let [before, one, two, three, four] = bars else { return false };
        before.low_db < -10.0 && one.low_db > -4.0 && three.low_db > -4.0
            && one.pulse >= 0.8 && three.pulse >= 0.8
            && one.low_db - two.low_db > 3.0 && three.low_db - four.low_db > 3.0
    })?[1].start_ms;
    let arrival = next.wall_of_in_song((entry - next.in_start_ms) as f64).round() as i64;
    let anchor = m.bass_swap?.at_ms;
    if arrival < m.in_fade_end_ms || !(12 * beat..=20 * beat).contains(&(anchor - arrival))
        || anchor + 2 * beat > m.duration_ms || anchor < 12 * beat { return None; }
    let beats = warp::Kept::of(a, b);
    if !warp::check(&next, &beats, anchor as f64).ok()? { return None; }
    let before = r.passage(m, anchor, false)?;
    if before.weight > -2.0 { return None; }
    let mid = BandMove { window: Window { start_ms: anchor - 12 * beat, end_ms: anchor + 4 * beat }, db: -6.0 };
    next.out_eq = Some(DeckEq { low: None, mid: Some(mid), high: None });
    let window = Window { start_ms: (anchor + 8 * beat).min(m.duration_ms), end_ms: anchor + 40 * beat };
    next.fader_ride = Some(FaderRide { window, db: (-before.weight as f32).clamp(2.0, 4.0), ..ride });
    let mut best = before.weight + 1.0;
    let mut chosen = None;
    for start in [arrival + 2 * beat, (arrival + anchor) / 2] {
        let swap = next.bass_swap.as_mut()?;
        swap.at_ms = start;
        swap.len_ms = anchor - start;
        let after = r.passage(&next, anchor, false)?;
        if after.weight > best && after.peak < before.peak + 3.0 && after.change <= before.change + 1.5 {
            best = after.weight;
            chosen = Some(next.clone());
        }
    }
    let mut p = chosen?;
    p.reason = "beat-matched, carrying the kick through alternating bars of the opening".into();
    Some(p)
}

/// When a pickup is already turned down, listen for a sustained
/// incoming part that never reaches the front. Trade midrange first
/// and keep the extra gain out of the incoming kick.
fn uncover(m: &TransitionPlan, r: &Records, hit: i64, beat: i64) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    if ride.db > -2.0 || ride.window.end_ms.abs_diff(hit) > (5 * beat) as u64
        || m.out_fade_start_ms < hit + 6 * beat || hit < m.in_heard_ms() + 8 * beat
        || hit + 12 * beat > m.out_fade_end_ms || m.highs_in.is_some() { return None; }
    let early = m.out_eq.is_some() && m.in_fade_end_ms <= hit - 3_800;
    let before = r.passage(m, hit, early)?;
    let limit = if early { -3.5 } else { -5.0 };
    if before.presence > limit { return None; }
    let mut next = m.clone();
    let window = |lo: i64, hi: i64| Window { start_ms: hit + lo * beat, end_ms: hit + hi * beat };
    if let Some(eq) = &mut next.out_eq {
        let mid = eq.mid.as_mut()?;
        if mid.db > -3.0 || mid.db < -7.0 || mid.window.end_ms.abs_diff(hit) > beat as u64
            || moves::lead_from(r.b, m.in_start_ms)? >= m.in_start_ms + m.in_sample_ms((hit - 3 * beat) as f64) as i64 { return None; }
        mid.db -= 2.0;
        let db = (-before.presence as f32 * 0.45).clamp(1.0, 3.5);
        next.fader_ride = Some(FaderRide { db, window: window(1, 11), ..ride });
        let low = Some(BandMove { window: window(-2, 10), db: -db });
        next.in_eq = Some(DeckEq { low, high: None, mid: None });
    } else {
        if ride.db > -4.0 || m.in_heard_ms() + 10 * beat > hit || m.out_tail.is_some()
            || !moves::drums_on(r.a, m.out_start_ms as f64 + m.out_heard_ms((hit - 4 * beat) as f64),
                m.out_start_ms as f64 + m.out_heard_ms(hit as f64)) { return None; }
        let mid = Some(BandMove { window: window(-8, 6), db: -8.0 });
        let high = Some(BandMove { window: window(-2, 6), db: -3.0 });
        next.out_eq = Some(DeckEq { low: None, mid, high });
        next.fader_ride = Some(FaderRide { window: window(-10, 2), ..ride });
    }
    let after = r.passage(&next, hit, early)?;
    if after.presence < before.presence + 1.0 || after.peak > before.peak + 1.5
        || after.change > before.change + 1.0 || after.weight < before.weight - 1.5 { return None; }
    next.reason += ", trading the midrange across the pickup";
    Some(next)
}

/// A clean repeat can still surface suddenly. When both the gain
/// and treble have been held down, reveal the hats on the last pass
/// before lifting the whole deck. Preserve the loop and the beat lock.
pub(super) fn surface(m: &TransitionPlan, r: &Records) -> Option<TransitionPlan> {
    let mut highs = m.highs_in?;
    let repeat = m.in_loop?;
    let ride = m.fader_ride?;
    let swap = m.bass_swap?;
    let bar = swap.len_ms;
    let hit = swap.at_ms + bar;
    if highs.db > -6.0 || (highs.at_ms + highs.len_ms).abs_diff(swap.at_ms) > STEP as u64
        || !(1_400..=2_800).contains(&bar) || repeat.repeats < 1 || repeat.ms < 2 * bar - 50
        || ride.db > -6.0 || ride.outgoing || ride.approach.is_some()
        || ride.window.end_ms.abs_diff(swap.at_ms) > STEP as u64
        || ride.window.end_ms - ride.window.start_ms > 2 * bar
        || m.out_unsung_from_ms.is_some() || m.held_back.is_some() || m.vocal_duck.is_some()
        || m.out_loop.is_some() || m.roll.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.reverb.is_some() || m.out_eq.is_some() || m.in_eq.is_some() { return None; }
    let from = hit - 5 * bar;
    if from < m.in_fade_end_ms || hit < m.in_delay_ms + m.repeats_ms() + repeat.ms - STEP
        || r.a.vocal_end_ms > m.out_start_ms + m.out_heard_ms(from as f64) as i64
        || r.b.vocal_start_ms <= m.in_start_ms || r.b.vocal_end_ms <= r.b.vocal_start_ms { return None; }
    let line = m.wall_of_in_song((r.b.vocal_start_ms - m.in_start_ms) as f64);
    if (line - hit as f64).abs() > bar as f64 { return None; }
    let mut next = m.clone();
    highs.at_ms = from;
    highs.len_ms = 3 * bar;
    next.highs_in = Some(highs);
    next.fader_ride = Some(FaderRide {
        window: Window { start_ms: hit - 4 * bar, end_ms: hit - bar / 2 }, ..ride
    });
    // The preview uses the repeated samples. A loud hat earlier in
    // the loop must not introduce another jump while we open it.
    let [old, _, dull, _] = r.listen::<75>(m, from)?;
    let [new, _, bright, _] = r.listen::<75>(&next, from)?;
    let peak = |p: &[f64]| p.windows(4).map(db).fold(f64::NEG_INFINITY, f64::max);
    if peak(&new) > peak(&old) + 1.0 || peak(&bright) > peak(&dull) + 1.5
        || step(&new) > step(&old) + 0.5 || step(&bright) > step(&dull) + 0.75 { return None; }
    next.reason += ", opening the loop gradually before the first line";
    next.takeover_ms = takeover(&next, r.a, r.b).or(m.takeover_ms);
    Some(next)
}

pub(super) fn shape(m: &TransitionPlan, r: &Records, hit: i64) -> Option<TransitionPlan> {
    if m.held_back.is_some() || m.vocal_duck.is_some() || m.in_eq.is_some() || m.mid_dip.is_some()
        || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.out_unsung_from_ms.is_some()
        || r.a.vocal_end_ms > m.out_start_ms || m.fader_ride?.outgoing || m.fader_ride?.approach.is_some() { return None; }
    let beat = 60_000.0 / r.a.outro_bpm / m.out_ratio_at(hit as f64);
    if !(300.0..=750.0).contains(&beat) { return None; }
    let beat = beat.round() as i64;
    let mut next = through_rests(m, r, hit, beat).or_else(|| uncover(m, r, hit, beat))?;
    next.takeover_ms = takeover(&next, r.a, r.b).or(m.takeover_ms);
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BarProfile, Edge};

    #[test]
    fn only_move_past_an_instrumental_repeat_with_matching_timbre() {
        let mut b = TrackAnalysis {
            lufs: -12.0,
            head: Some(Edge { parts: vec![160; 4 * Edge::LEVELS], ..Default::default() }),
            intro_bars: (0..8).map(|i| BarProfile {
                start_ms: 2_000 * i, level_db: -12.0, repeat4: Some(0.95), ..Default::default()
            }).collect(),
            ..Default::default()
        };
        assert_eq!(repeat(&b, 0), Some(8_000));
        b.intro_bars[1].repeat4 = Some(0.55);
        assert_eq!(repeat(&b, 0), None);
        b.intro_bars[1].repeat4 = None;
        assert_eq!(repeat(&b, 0), None);
        b.intro_bars[1].repeat4 = Some(0.95);
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 2] = 28;
        assert_eq!(repeat(&b, 0), None);
    }
}
