//! Shape the lead, faders and effects on the settled deck clocks.
//! These decisions leave the cues, rates and bass handoff intact.

use super::bridge::{Levels, takeover};
use super::ear::{BAND, BASS, DRUMS, VOICE};
use super::{NOISE_DB, NOISE_FROM_HZ, NOISE_TO_HZ, RISER_FROM_HZ, RISER_MS, low_pass, moves, sings_after, sings_before};
use crate::types::{BandMove, DeckEq, Edge, NoiseSweep, Sweep, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// A sustained entrance on a measured downbeat. Use the actual bar
/// spacing here, since the planner can count either song in half time.
fn arrives(b: &TrackAnalysis, hit: i64) -> bool {
    let Some(bars) = b.intro_bars.windows(3).find(|bars| bars[1].start_ms.abs_diff(hit) <= 150) else { return false };
    let (before, first, next) = (&bars[0], &bars[1], &bars[2]);
    let bar = first.start_ms - before.start_ms;
    (1_000..=4_000).contains(&bar) && (next.start_ms - first.start_ms).abs_diff(bar) <= (bar / 8) as u64
        && b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 150)
        && first.low_db - before.low_db >= 8.0 && first.level_db - before.level_db >= 3.0
        && [first, next].iter().all(|x| moves::kick(x) && x.level_db >= -4.0 && x.low_db >= -4.0)
}

const STEP: i64 = Edge::LEVEL_MS;

/// Separation used the first available rest. Once the deck clocks have
/// settled, a whole answering line may still fit before the other singer.
/// Leave a full block of air on each side and never cross a timed word.
fn last_rest(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, from: i64, hit: i64) -> Option<i64> {
    use crate::automix::trust::REST_DB;
    let first = m.wall_of_out_heard((from - m.out_start_ms) as f64).round() as i64;
    if first < m.in_heard_ms() || first + 1_200 >= hit || m.in_loop.is_some() || m.out_loop.is_some()
        || m.held_back.is_some() || m.vocal_duck.is_some() || b.vocal_end_ms <= b.vocal_start_ms { return None; }
    let voice = a.tail.as_ref()?.part(VOICE);
    let offset = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    let mut heard = 0;
    for t in (first..hit.min(m.out_fade_start_ms)).step_by(STEP as usize) {
        let right = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        if right >= b.vocal_start_ms || moves::sings_over(b, b.head.as_ref(), false, right as f64, REST_DB)? { break; }
        let left = m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
        let i = usize::try_from((left - offset).div_euclid(STEP)).ok()?;
        if -0.5 * f32::from(*voice.get(i)?) >= a.lufs - moves::LEAD_UNDER_DB {
            heard += STEP;
        } else if heard >= 800 && !moves::sings_over(a, a.tail.as_ref(), true, left as f64, REST_DB)?
            && !a.vocals.iter().any(|v| v.start_ms < left + STEP && v.end_ms > left - STEP) {
            return Some(left);
        }
    }
    None
}

pub(super) fn shape(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, previous: Option<TransitionKind>) {
    let Some(swap) = m.bass_swap else { return };
    let hit = swap.at_ms + swap.len_ms;
    if m.kind != TransitionKind::BeatMatched || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return; }
    if let Some(from) = m.out_unsung_from_ms {
        if let Some(rest) = last_rest(m, a, b, from, hit) {
            m.out_unsung_from_ms = Some(rest);
            m.reason += ", keeping the last line before the pickup";
        }
        return;
    }
    if m.out_fade_start_ms < swap.at_ms
        || m.in_low_pass.is_some() || m.roll.is_some() || m.brake.is_some() || m.echo.is_some() || m.reverb.is_some()
        || m.out_loop.is_some() || m.in_loop.is_some() || m.held_back.is_some() || m.vocal_duck.is_some() { return; }
    if roll_into_fill(m, a, b, hit, previous == Some(TransitionKind::BeatMatched)).is_some() { return; }
    if let Some(balance) = balance(m, a, b, hit) {
        match balance {
            Balance::Yield => {
                let window = Window { start_ms: hit - 8_000, end_ms: hit - 4_000 };
                let band = Some(BandMove { window, db: -15.0 });
                m.out_eq = Some(DeckEq { low: None, mid: band, high: band });
                m.reason += ", making space for the pickup";
            }
            Balance::Tail | Balance::Quiet => {
                if matches!(balance, Balance::Quiet) {
                    m.out_fade_start_ms = hit - 2_600;
                    m.takeover_ms = takeover(m, a, b).or(m.takeover_ms);
                }
                m.low_pass = Some(low_pass(hit - 5_500, hit + 500, 650.0));
                m.reason += ", clearing the old lead before the handoff";
            }
        }
    } else if previous != Some(TransitionKind::BeatMatched) && swap.len_ms <= 300 && hit - m.in_heard_ms() >= 2_800
        && m.high_pass.is_none() && m.noise.is_none() {
        into_drop(m, a, b, hit);
    }
}

enum Balance {
    /// Lower the old mids and highs before an exposed pickup.
    Yield,
    /// Carry the old rhythm under a closing low-pass filter.
    Tail,
    /// Start fading early enough to hear the next instrument.
    Quiet,
}

/// Listen through four seconds on either side of the change. A bright
/// solo over an empty pickup needs its full release. Ease it down only
/// where the next record can carry both the pickup and the answer.
fn balance(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, hit: i64) -> Option<Balance> {
    if m.out_eq.is_some() || m.in_eq.is_some() || m.mid_dip.is_some() || hit - m.in_heard_ms() < 5_500
        || m.in_fade_end_ms > hit || m.out_fade_end_ms < hit + 500 { return None; }
    // A hard stop into a much quieter instrumental can happen before
    // the outgoing filter has even opened its sweep. Let the plucked
    // notes through while the old rhythm still has something to give.
    if m.out_fade_end_ms < hit + 2_400 {
        let start = m.out_start_ms + m.out_heard_ms((hit - 2_600) as f64).round() as i64;
        let intro = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
        if m.in_gain_db >= 4.0 && m.low_pass.is_some_and(|s| s.start_ms >= hit)
            && m.in_fade_end_ms <= hit - 2_600 && !sings_after(a, start as f64)
            && !sings_before(b, (intro + 2_000) as f64) && Levels::intro(b)?.db(intro - 2_000, 10)? >= b.lufs - 5.0
            && Levels::outro(a)?.db(start, 5)? >= a.lufs && super::forecast::descent(m, a, b, hit)?.fall >= 4.0 {
            return Some(Balance::Quiet);
        }
        return None;
    }
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let old = |part| Levels::ending(a, tail.part(part));
    let new = |part| Levels::starting(head.part(part));
    let mids = Levels::ending(a, &tail.mids);
    let highs = Levels::ending(a, &tail.highs);
    let level = Levels::intro(b)?;
    let left = 10f64.powf(f64::from(a.lufs) / 10.0);
    let right = 10f64.powf(f64::from(b.lufs) / 10.0);
    // Count 200 ms blocks, so a loud transient earns at most one
    // vote out of twenty. All thresholds are shares of song power.
    let (mut singer, mut drums, mut bright, mut both) = (0, 0, 0, 0);
    let (mut before, mut after, mut pickup, mut answer) = (0, 0, 0, 0);
    let (mut harmonics, mut solo) = (0, 0);
    for t in (hit - 4_000..hit + 4_000).step_by(STEP as usize) {
        let x = m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        let sung = new(VOICE).power(y)? > 0.05 * right;
        let up = level.power(y)? > 0.4 * right;
        if t < hit {
            if sung { before += 1; }
            if up { pickup += 1; }
            if old(VOICE).power(x)? > 0.1 * left { singer += 1; }
            if highs.power(x)? > 0.1 * left { bright += 1; }
            if old(DRUMS).power(x)? > 0.25 * left { drums += 1; }
            if new(BAND).power(y)? > 0.2 * right && new(DRUMS).power(y)? > 0.16 * right { both += 1; }
        } else {
            if sung { after += 1; }
            if up { answer += 1; }
            if new(BAND).power(y)? > 0.5 * right { solo += 1; }
            // Distorted bass can own the midrange even when the
            // separated band is quiet. A bass swap leaves its harmonics.
            if t >= m.out_fade_end_ms { continue; }
            let mid = mids.power(x)?;
            let others = old(DRUMS).power(x)? + old(BAND).power(x)? + old(VOICE).power(x)?;
            if mid > 2.0 * others && mid > 0.08 * left && old(BASS).power(x)? > 0.04 * left { harmonics += 1; }
        }
    }
    // The incoming fader must be fully open by the time the
    // outgoing equalizer has handed over the mids and highs.
    let early = hit - m.in_fade_end_ms >= 4_000 && hit - m.in_heard_ms() >= 8_000;
    if harmonics >= 10 && after >= 6 {
        return Some(if before >= 10 && early { Balance::Yield } else { Balance::Tail });
    }
    if before > 3 || pickup < 10 || answer < 15 || bright < 7 { return None; }
    // A band already up behind the new verse needs room for its
    // pickup. A sustained old vocal should crest before it trails off.
    if early && drums >= 12 && singer < 4 && both >= 8 && after >= 10 && bright >= 10 {
        Some(Balance::Yield)
    } else if singer >= 9 && m.low_pass.is_some() && (after >= 10 || solo >= 12 && m.out_tail.is_some()) {
        Some(Balance::Tail)
    } else {
        None
    }
}

/// Two bars can be enough when the incoming riff is already audible.
/// Leave lone hits, an existing effect, a sung pickup or a busy high
/// end alone. The music supplies the buildup in those cases.
fn into_drop(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, hit: i64) {
    let incoming = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    let start = (hit - RISER_MS as i64).max(m.in_heard_ms());
    let outgoing = m.out_start_ms as f64 + m.out_heard_ms(start as f64);
    if sings_after(a, outgoing) || sings_before(b, (incoming + 1_000) as f64)
        || !arrives(b, incoming) || moves::lead_from(b, m.in_start_ms).is_some_and(|t| t < incoming) { return; }
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return };
    let end = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    let Some(old) = Levels::ending(a, &tail.highs).db(end - 10 * STEP, 10) else { return };
    let Some(bright) = Levels::starting(&head.highs).db(incoming - 10 * STEP, 10) else { return };
    if old > a.lufs - 10.0 || bright > b.lufs - 10.0 { return; }
    let strong = old < a.lufs - 15.0 && bright < b.lufs - 15.0;
    let window = Window { start_ms: start, end_ms: hit };
    m.high_pass = Some(Sweep { start_ms: start, end_ms: hit, from_hz: RISER_FROM_HZ, to_hz: if strong { 260.0 } else { 155.0 } });
    m.noise = Some(NoiseSweep { window, from_hz: NOISE_FROM_HZ, to_hz: NOISE_TO_HZ, db: if strong { NOISE_DB } else { NOISE_DB - 6.0 } });
    m.reason += ", short build to the new bass line";
}

/// A recorded buildup can end in a kick or a break. Look for sustained
/// treble that rises above the preceding percussion and stops on the
/// downbeat. A single cymbal crash shouldn't qualify.
pub(super) fn recorded_build(b: &TrackAnalysis, hit: i64) -> Option<bool> {
    let highs = Levels::starting(&b.head.as_ref()?.highs);
    let at = (hit + STEP / 2) / STEP * STEP;
    let peak = highs.db(at - 4 * STEP, 4)?;
    let before = highs.db(at - 12 * STEP, 5)?;
    let after = highs.db(at + STEP, 4)?;
    if peak < b.lufs - 20.0 || peak < before + 4.0 || peak < after + 6.0 { return Some(false); }
    for i in 1..=4 {
        if highs.db(at - i * STEP, 1)? < peak - 4.0 { return Some(false); }
    }
    Some(true)
}

/// Drums getting louder right up to a break is a fill
/// worth keeping. Check each block so an isolated kick cannot pass.
pub(super) fn drum_finish(a: &TrackAnalysis, at: i64) -> Option<bool> {
    let drums = Levels::ending(a, a.tail.as_ref()?.part(DRUMS));
    let peak = drums.db(at - 6 * STEP, 6)?;
    if peak < a.lufs - 3.0 || peak < drums.db(at - 12 * STEP, 6)? + 2.0
        || drums.db(at + STEP, 5)? > peak - 10.0 { return Some(false); }
    for i in 1..=6 {
        if drums.db(at - i * STEP, 1)? < peak - 6.0 { return Some(false); }
    }
    Some(true)
}

/// Look for six distinct attacks in the last two beats. The 200 ms
/// band levels can identify a build but cannot resolve its rhythm.
/// Read the 20 ms envelope on the incoming clock, compare on the mix
/// clock, and keep the recorded offset rather than quantizing it away.
fn triplet_delay(m: &TransitionPlan, b: &TrackAnalysis, hit: i64, beat: f64) -> Option<i64> {
    let wave = &b.head.as_ref()?.waveform;
    let mut delays = [0; 6];
    for (i, delay) in delays.iter_mut().enumerate() {
        let grid = hit as f64 - (6 - i) as f64 * beat / 3.0;
        let index = |t| (m.in_start_ms + m.in_sample_ms(t).round() as i64).div_euclid(Edge::WAVE_MS);
        let first = index(grid - Edge::WAVE_MS as f64).max(1) as usize;
        let last = usize::try_from(index(grid + beat / 6.0)).ok()?;
        let cells = wave.get(first - 1..=last)?;
        // Five high bits encode level in 2 dB steps. A rise of at
        // least 6 dB distinguishes each hit from a sustained wash.
        let (j, rise) = cells.windows(2).map(|w| (w[1] >> 3).saturating_sub(w[0] >> 3))
            .enumerate().max_by_key(|&(_, rise)| rise)?;
        if rise < 3 { return None; }
        let source = (first + j) as i64 * Edge::WAVE_MS - m.in_start_ms;
        *delay = (m.wall_of_in_song(source as f64) - grid).round() as i64;
    }
    delays.sort_unstable();
    if delays[5] - delays[0] > 2 * Edge::WAVE_MS { return None; }
    let delay = (delays[2] + delays[3]) / 2;
    (delay >= -Edge::WAVE_MS && delay as f64 <= beat / 6.0).then_some(delay.max(0))
}

/// Repeat the outgoing kick only if it can follow the recorded fill.
fn roll_into_fill(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, hit: i64, again: bool) -> Option<()> {
    if m.out_fade_start_ms != hit || m.high_pass.is_some() || m.noise.is_some()
        || m.out_eq.is_some() || m.in_eq.is_some() || m.bend.is_some() || m.out_glide.is_some()
        || !m.in_rates.is_empty() || !m.out_rates.is_empty() || !(118.0..=180.0).contains(&a.outro_bpm)
        || sings_after(a, m.out_start_ms as f64) { return None; }
    let beat = 60_000.0 / a.outro_bpm;
    if ((hit - m.in_fade_end_ms) as f64) < 16.0 * beat { return None; }
    let cue = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    let down = b.intro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms.abs_diff(cue) <= 35)?.at_ms;
    let head = Levels::intro(b)?;
    let landing = head.db(down, 5)?;
    if !recorded_build(b, down)? || landing < b.lufs - 3.0 || landing - head.db(down - 4 * STEP, 4)? < 6.0
        || !moves::bar_at(&b.intro_bars, down as f64 + beat).is_some_and(moves::kick) { return None; }
    let end = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    if drum_finish(a, end)? { return None; }
    let delay = triplet_delay(m, b, hit, beat)?;
    let mut next = m.clone();
    if !moves::roll(&mut next, a, b, beat, again) { return None; }
    let roll = next.roll.as_mut().filter(|r| !r.incoming)?;
    // The captured sample starts just before the kick itself.
    roll.triplet_delay_ms = Some((delay - moves::ROLL_AHEAD_MS as i64).max(0));
    next.out_tail = None;
    next.reason += ", following the recorded triplets";
    *m = next;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BarProfile, BassSwap, Beat};

    const VOCAL: usize = VOICE * Edge::LEVELS;

    fn pair() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let edge = Edge {
            levels: vec![28; n], highs: vec![70; n], mids: vec![40; n], parts: vec![160; 4 * n], ..Edge::default()
        };
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -14.0, tail: Some(edge.clone()), ..Default::default() };
        let first = BarProfile { start_ms: 10_000, pulse: 0.9, ..Default::default() };
        let b = TrackAnalysis {
            duration_ms: 60_000, lufs: -14.0, head: Some(edge),
            intro_beats: vec![Beat { at_ms: 10_000, downbeat: true, sure: true }],
            intro_bars: vec![
                BarProfile { start_ms: 8_000, low_db: -12.0, level_db: -5.0, ..first },
                first, BarProfile { start_ms: 12_000, ..first },
            ], ..Default::default()
        };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.out_fade_start_ms = 10_000;
        m.in_fade_end_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 9_800, len_ms: 200, cut_hz: 180.0 });
        (m, a, b)
    }

    #[test]
    fn a_recorded_build_needs_a_sustained_rise_and_a_release() {
        let (_, _, mut b) = pair();
        let at = 50;
        let fill = |b: &mut TrackAnalysis, start, end, value| {
            b.head.as_mut().unwrap().highs[start..end].fill(value);
        };
        fill(&mut b, at - 1, at, 30);
        assert_eq!(recorded_build(&b, 10_000), Some(false), "single crash");
        fill(&mut b, at - 4, at, 32);
        assert_eq!(recorded_build(&b, 10_050), Some(true));
        fill(&mut b, at, at + 5, 32);
        assert_eq!(recorded_build(&b, 10_000), Some(false), "continuing hats");
        assert_eq!(recorded_build(&b, 500), None);
        b.head.as_mut().unwrap().highs.clear();
        assert_eq!(recorded_build(&b, 10_000), None);
    }

    #[test]
    fn a_running_drum_finish_needs_a_build_and_a_break() {
        let (_, mut a, _) = pair();
        let fill = |a: &mut TrackAnalysis, start, end, value| {
            a.tail.as_mut().unwrap().parts[start..end].fill(value);
        };
        fill(&mut a, 194, 200, 26);
        assert_eq!(drum_finish(&a, 40_000), Some(true));
        fill(&mut a, 197, 198, 100);
        assert_eq!(drum_finish(&a, 40_000), Some(false), "separate hits");
        fill(&mut a, 194, 206, 26);
        assert_eq!(drum_finish(&a, 40_000), Some(false), "continuing groove");
    }

    #[test]
    fn a_straight_or_incomplete_fill_does_not_trigger_triplets() {
        let (mut m, _, mut b) = pair();
        m.in_start_ms = 2_000;
        m.in_delay_ms = 1_000;
        let mut wave = vec![12 << 3; 550];
        for i in (502..550).step_by(6) { wave[i] = 20 << 3; }
        b.head.as_mut().unwrap().waveform = wave;
        assert_eq!(triplet_delay(&m, &b, 10_000, 480.0), None);
        let mut wave = vec![12 << 3; 550];
        for i in (504..550).step_by(8) { wave[i] = 20 << 3; }
        b.head.as_mut().unwrap().waveform = wave;
        assert_eq!(triplet_delay(&m, &b, 10_000, 480.0), Some(40));
        b.head.as_mut().unwrap().waveform.truncate(540);
        assert_eq!(triplet_delay(&m, &b, 10_000, 480.0), None);
    }

    #[test]
    fn the_outgoing_kick_can_extend_a_short_recorded_fill() {
        let (mut m, mut a, mut b) = pair();
        a.bpm = 120.0;
        a.outro_bpm = 120.0;
        a.stability = 1.0;
        b.bpm = 120.0;
        b.stability = 1.0;
        a.outro_beats.push(Beat { at_ms: 48_000, downbeat: true, sure: true });
        a.outro_bars = (0..5).map(|i| BarProfile {
            start_ms: 42_000 + i * 2_000, pulse: 1.0, ..Default::default()
        }).collect();
        let head = b.head.as_mut().unwrap();
        head.highs[46..50].fill(42);
        head.levels[46..50].fill(54);
        let mut plain = m.clone();
        shape(&mut plain, &a, &b, None);
        assert!(plain.roll.is_none(), "coarse levels cannot resolve the rhythm");
        let wave = &mut b.head.as_mut().unwrap().waveform;
        *wave = vec![12 << 3; 500];
        for i in [452, 460, 469, 477, 485, 494] { wave[i] = 20 << 3; }
        shape(&mut m, &a, &b, None);
        let roll = m.roll.expect("the roll leads into the recorded downbeat");
        assert!(!roll.incoming);
        assert_eq!(roll.triplet_delay_ms, Some(34));
        assert_eq!(roll.end_ms, 10_000);
        assert_eq!(m.out_fade_end_ms, 10_020);
    }

    #[test]
    fn a_short_build_lands_on_the_recorded_downbeat() {
        let (mut m, a, b) = pair();
        m.in_start_ms = 1_000;
        m.in_delay_ms = 1_000;
        let mut skip = m.clone();
        shape(&mut skip, &a, &b, Some(TransitionKind::BeatMatched));
        assert_eq!(skip, m);
        shape(&mut m, &a, &b, None);
        let rise = m.noise.unwrap();
        assert_eq!((rise.window.start_ms, rise.window.end_ms), (6_500, 10_000));
        assert_eq!(m.high_pass.unwrap().end_ms, rise.window.end_ms);
        assert_eq!(rise.db, NOISE_DB);
        let once = m.clone();
        shape(&mut m, &a, &b, None);
        assert_eq!(once, m);
    }

    #[test]
    fn a_guess_a_single_hit_and_a_sung_pickup_are_not_builds() {
        let (m, a, b) = pair();
        let unchanged = |b: TrackAnalysis| {
            let mut next = m.clone();
            shape(&mut next, &a, &b, None);
            assert_eq!(next, m);
        };
        let mut guess = b.clone();
        guess.intro_beats[0].sure = false;
        unchanged(guess);
        let mut lone = b.clone();
        lone.intro_bars[2].pulse = 0.0;
        unchanged(lone);
        let mut late = b.clone();
        late.intro_beats[0].at_ms += 450;
        unchanged(late);
        let mut bright = b.clone();
        bright.head.as_mut().unwrap().highs.fill(36);
        unchanged(bright);
        let mut unknown = b.clone();
        unknown.head.as_mut().unwrap().highs.clear();
        unchanged(unknown);
        unchanged(TrackAnalysis { vocal_start_ms: 8_000, vocal_end_ms: 11_000, ..b });
    }

    #[test]
    fn a_bass_line_can_keep_playing_in_the_mids_after_the_swap() {
        let (m, mut a, mut b) = pair();
        b.vocal_start_ms = 10_000;
        b.vocal_end_ms = 40_000;
        b.head.as_mut().unwrap().parts[VOCAL + 50..VOCAL + 70].fill(36);
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut next = m.clone();
            shape(&mut next, a, b, None);
            next
        };
        let n = Edge::LEVELS;
        let fill = |a: &mut TrackAnalysis, part: usize, level| a.tail.as_mut().unwrap().parts[part * n..(part + 1) * n].fill(level);
        assert_eq!(play(&a, &b), m);
        fill(&mut a, BASS, 32);
        let tail = play(&a, &b);
        assert!(tail.low_pass.unwrap().start_ms < 9_800);
        assert_eq!(tail.bass_swap, m.bass_swap);
        b.head.as_mut().unwrap().parts[VOCAL + 30..VOCAL + 50].fill(36);
        let pickup = play(&a, &b).out_eq.unwrap();
        assert_eq!(pickup.low, None);
        assert_eq!(pickup.mid.unwrap().window.end_ms, 6_000);
        fill(&mut a, BAND, 32);
        assert_eq!(play(&a, &b), m, "the middle is accounted for by the band");
    }

    #[test]
    fn ease_into_a_quieter_instrumental_before_the_band_stops() {
        let (mut m, mut a, mut b) = pair();
        m.out_fade_end_ms = 11_000;
        m.in_gain_db = 6.0;
        m.low_pass = Some(low_pass(10_000, 11_000, 6_000.0));
        let tail = a.tail.as_mut().unwrap();
        tail.bass_percent = vec![40; Edge::LEVELS];
        for (band, level) in [(&mut tail.levels, 20), (&mut tail.mids, 26), (&mut tail.highs, 44)] {
            band[..247].fill(level);
            band[247..].fill(100);
        }
        b.lufs = -20.0;
        let head = b.head.as_mut().unwrap();
        head.levels.fill(44);
        head.mids.fill(48);
        head.bass_percent = vec![15; Edge::LEVELS];
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut next = m.clone();
            shape(&mut next, a, b, None);
            next
        };
        let next = play(&a, &b);
        assert!(next.out_fade_start_ms < m.out_fade_start_ms);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.takeover_ms, takeover(&next, &a, &b));
        a.vocal_end_ms = 49_000;
        assert_eq!(play(&a, &b), m);
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels.clear();
        assert_eq!(play(&a, &b), m);
    }

    #[test]
    fn let_a_bright_refrain_trail_off_only_for_a_full_answer() {
        let (mut m, mut a, mut b) = pair();
        m.low_pass = Some(low_pass(10_000, 20_000, 800.0));
        let tail = a.tail.as_mut().unwrap();
        tail.highs.fill(38);
        tail.parts[VOCAL + 240..VOCAL + 260].fill(32);
        let play = |b: &TrackAnalysis| {
            let mut next = m.clone();
            shape(&mut next, &a, b, None);
            next
        };
        b.vocal_start_ms = 10_000;
        b.vocal_end_ms = 40_000;
        b.head.as_mut().unwrap().parts[VOCAL + 50..VOCAL + 70].fill(34);
        let next = play(&b);
        assert!(next.low_pass.unwrap().end_ms < m.out_fade_end_ms);
        assert_eq!(next.out_fade_start_ms, m.out_fade_start_ms);
        b.head.as_mut().unwrap().levels[50..70].fill(72);
        assert_eq!(play(&b), m);
        b.head.as_mut().unwrap().levels.fill(28);
        b.head.as_mut().unwrap().parts[VOCAL + 30..VOCAL + 50].fill(34);
        assert_eq!(play(&b), m, "leave a duet to the vocal planner");
    }

    #[test]
    fn two_drummers_can_trade_places_before_the_first_sung_downbeat() {
        let (m, mut a, mut b) = pair();
        let tail = a.tail.as_mut().unwrap();
        tail.highs.fill(34);
        tail.parts[230..250].fill(32);
        b.vocal_start_ms = 10_000;
        b.vocal_end_ms = 40_000;
        let head = b.head.as_mut().unwrap();
        head.parts[VOCAL + 50..VOCAL + 70].fill(34);
        head.parts[630..650].fill(34);
        head.parts[30..50].fill(34);
        let mut next = m.clone();
        shape(&mut next, &a, &b, None);
        assert_eq!(next.out_eq.unwrap().mid.unwrap().window.end_ms, 6_000);
        let mut bare = m.clone();
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        shape(&mut bare, &a, &b, None);
        assert_eq!(bare, m);
    }

    #[test]
    fn one_more_line_fits_only_when_both_recordings_have_room() {
        let (mut m, mut a, mut b) = pair();
        m.out_unsung_from_ms = Some(44_000);
        b.vocal_start_ms = 9_500;
        b.vocal_end_ms = 20_000;
        a.tail.as_mut().unwrap().parts[VOCAL + 225..VOCAL + 231].fill(32);
        let mut next = m.clone();
        shape(&mut next, &a, &b, None);
        let rest = next.out_unsung_from_ms.unwrap();
        assert!((46_400..47_000).contains(&rest), "{rest}");
        b.head.as_mut().unwrap().parts[VOCAL + 20..VOCAL + 26].fill(30);
        let mut together = m.clone();
        shape(&mut together, &a, &b, None);
        assert_eq!(together, m);
        b.head.as_mut().unwrap().parts.fill(160);
        a.vocals.push(crate::types::VocalSpan { start_ms: 45_000, end_ms: 52_000 });
        let mut word = m.clone();
        shape(&mut word, &a, &b, None);
        assert_eq!(word, m);
    }
}
