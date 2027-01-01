//! Shape the lead, faders and effects on the settled deck clocks.
//! These decisions leave the cues, rates and bass handoff intact.

use super::bridge::{Levels, takeover};
use super::ear::{BAND, BASS, DRUMS, VOICE};
use super::{NOISE_DB, NOISE_FROM_HZ, NOISE_TO_HZ, RISER_FROM_HZ, RISER_MS, low_pass, moves, sings_after, sings_before};
use crate::types::{BandMove, DeckEq, Edge, NoiseSweep, Sweep, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// A sustained entrance on a measured downbeat. Use the actual bar
/// spacing here, since the planner can count either song in half time.
pub(super) fn arrives(b: &TrackAnalysis, hit: i64) -> bool {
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
    let beat = 60_000.0 / a.outro_bpm / m.out_ratio_at(hit as f64);
    if moves::shared_groove(m, a, b, hit as f64, beat) { return; }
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

/// Only replace an isolated percussion fill. A singer, riff or bass
/// pickup must survive even when there are bright hats over it.
fn percussion_fill(b: &TrackAnalysis, from: i64, down: i64) -> Option<bool> {
    let edge = b.head.as_ref()?;
    let at = (down + STEP / 2) / STEP * STEP;
    let highs = Levels::starting(&edge.highs);
    let mids = Levels::starting(&edge.mids);
    if highs.db(at - 4 * STEP, 4)? < mids.db(at - 4 * STEP, 4)? + 8.0 { return Some(false); }
    for t in (from..at).step_by(STEP as usize) {
        let drums = Levels::starting(edge.part(DRUMS)).power(t)?;
        let other = |part| Levels::starting(edge.part(part)).power(t);
        if drums < 4.0 * (other(VOICE)? + other(BAND)? + other(BASS)?) { return Some(false); }
    }
    Some(true)
}

/// The pickup may already be carrying the build. Inspect both decks
/// on their own clocks, including loops and tempo changes. A single
/// kick or cymbal is not a second sustained rhythm.
pub(super) fn busy_pickup(m: &TransitionPlan, song: &TrackAnalysis, incoming: bool, hit: f64, beat: f64) -> bool {
    let edge = if incoming { &song.head } else { &song.tail };
    let Some(edge) = edge else { return false };
    let levels = |data| if incoming { Levels::starting(data) } else { Levels::ending(song, data) };
    let drums = levels(edge.part(DRUMS));
    let highs = levels(&edge.highs);
    let voice = levels(edge.part(VOICE));
    let mut busy = 0;
    for i in 0..4 {
        let t = hit - (0.25 + 0.5 * i as f64) * beat;
        let at = if incoming {
            if t < m.in_heard_ms() as f64 { continue; }
            m.in_start_ms + m.in_sample_ms(t).round() as i64
        } else {
            m.out_start_ms + m.out_heard_ms(t).round() as i64
        };
        let loud = |band: &Levels<'_>, db| band.db(at - STEP / 2, 1).is_some_and(|x| x >= song.lufs - db);
        if loud(&voice, 10.0) { return true; }
        if loud(&drums, 7.0) || loud(&highs, 14.0) { busy += 1; }
    }
    busy >= 3
}

/// A kick by itself leaves room for a noise sweep. Listen to the
/// treble in the last second, where the sweep would be brightest.
pub(super) fn bright_finish(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, hit: i64) -> bool {
    let old = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    let new = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    let bright = |highs: Levels<'_>, at, lufs| {
        highs.db(at - 5 * STEP, 5).is_some_and(|db| db > lufs - 11.0)
    };
    recorded_build(b, new) == Some(true)
        || a.tail.as_ref().is_some_and(|e| bright(Levels::ending(a, &e.highs), old, a.lufs))
        || b.head.as_ref().is_some_and(|e| bright(Levels::starting(&e.highs), new, b.lufs))
}

/// A bar can have a strong pulse while the beat about to be repeated
/// is actually a vocal, a chord, or just a bass note.
pub(super) fn roll_source(song: &TrackAnalysis, incoming: bool, attack: f64, length: f64) -> bool {
    let edge = if incoming { &song.head } else { &song.tail };
    let Some(edge) = edge else { return true };
    if edge.parts.is_empty() { return true; }
    let power = |part, t| {
        let data = edge.part(part);
        let band = if incoming { Levels::starting(data) } else { Levels::ending(song, data) };
        band.power(t)
    };
    let sample = |t| (attack + length * t) as i64;
    let Some(drum) = power(DRUMS, sample(0.15)) else { return false };
    if drum < 10f64.powf(f64::from(song.lufs - 12.0) / 10.0) { return false; }
    for t in [sample(0.15), sample(0.5), sample(0.85)] {
        let Some(vocal) = power(VOICE, t) else { return false };
        let Some(band) = power(BAND, t) else { return false };
        if vocal * 16.0 > drum || band * 2.0 > drum { return false; }
    }
    true
}

/// A steady beat can stop under the roll and leave the tune alone. Going
/// round the captured kick would then erase that entrance. Listen to every
/// beat the roll replaces, on the deck's own clock.
pub(super) fn lead_returns(m: &TransitionPlan, song: &TrackAnalysis, incoming: bool, start: f64, beat: f64, beats: usize) -> bool {
    let edge = if incoming { &song.head } else { &song.tail };
    let Some(edge) = edge.as_ref().filter(|e| !e.parts.is_empty()) else { return false };
    // The tune and the drums over one beat, dB against the song's loudness.
    let heard = |k: usize| {
        let (mut lead, mut rhythm, mut singing) = (0.0, 0.0, 0.0);
        for part in [0.25, 0.5, 0.75] {
            let t = start + (k as f64 + part) * beat;
            let at = if incoming {
                m.in_start_ms as f64 + m.in_sample_ms(t)
            } else {
                m.out_start_ms as f64 + m.out_heard_ms(t)
            } as i64;
            let power = |part| {
                let data = edge.part(part);
                let band = if incoming { Levels::starting(data) } else { Levels::ending(song, data) };
                band.power(at)
            };
            let vocal = power(VOICE)?;
            singing += vocal;
            lead += power(BAND)? + vocal;
            rhythm += power(DRUMS)? + power(BASS)?;
        }
        let db = |power: f64| 10.0 * (power / 3.0).log10() - f64::from(song.lufs);
        Some((db(lead), db(rhythm), db(singing)))
    };
    let Some((kept, _, _)) = heard(0) else { return false };
    // Two beats running, so one stab or a gap between kicks is not an entrance.
    let mut run = 0;
    for k in 1..beats {
        // A bass-driven build can continue through a drum break. A new
        // instrument must emerge over both, but a singer still takes priority.
        let returns = heard(k).is_some_and(|(lead, rhythm, singing)| {
            lead >= RETURN_DB && (lead >= rhythm + RETURN_OVER_RHYTHM_DB || singing >= RETURN_DB) && lead >= kept + RETURN_RISE_DB
        });
        run = if returns { run + 1 } else { 0 };
        if run == 2 { return true; }
    }
    false
}

/// A returning tune is this loud against its song, this far over the rhythm,
/// and this much louder than in the beat the roll would repeat, dB.
const RETURN_DB: f64 = -10.0;
const RETURN_OVER_RHYTHM_DB: f64 = 3.0;
const RETURN_RISE_DB: f64 = 4.0;

/// Give the roll the space occupied by the incoming percussion.
fn roll_into_fill(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, hit: i64, again: bool) -> Option<()> {
    if m.out_fade_start_ms != hit || m.high_pass.is_some() || m.noise.is_some()
        || m.out_eq.is_some() || m.in_eq.is_some() || m.bend.is_some() || m.out_glide.is_some()
        || !m.in_rates.is_empty() || !m.out_rates.is_empty() || !(118.0..=180.0).contains(&a.outro_bpm)
        || sings_after(a, m.out_start_ms as f64) { return None; }
    let beat = 60_000.0 / a.outro_bpm;
    if ((hit - m.in_fade_end_ms) as f64) < 16.0 * beat { return None; }
    let cue = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    // Allow a slightly early downbeat only once the fader is fully open.
    // Reserve a millisecond for rounding between the deck and output clocks.
    let open = hit as f64 - crate::types::Roll::PICKUP_MS + 1.0;
    let first = m.in_start_ms + m.in_sample_ms(open).ceil() as i64;
    let down = b.intro_beats.iter().find(|x| x.sure && x.downbeat && (first..=cue + 35).contains(&x.at_ms))?.at_ms;
    let head = Levels::intro(b)?;
    let landing = head.db(down, 5)?;
    if !recorded_build(b, down)? || landing < b.lufs - 3.0 || landing - head.db(down - 4 * STEP, 4)? < 6.0
        || !moves::bar_at(&b.intro_bars, down as f64 + beat).is_some_and(moves::kick) { return None; }
    let end = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    if drum_finish(a, end)? { return None; }
    let from = m.in_start_ms + m.in_sample_ms(hit as f64 - 3.0 * beat).floor() as i64;
    if !percussion_fill(b, from, down)? { return None; }
    let mut next = m.clone();
    if !moves::try_roll(&mut next, a, b, beat, again, moves::RollRoom::Solo) { return None; }
    let roll = next.roll.as_mut().filter(|r| !r.incoming)?;
    roll.solo_finish = true;
    // Keep weight in the roll until its final two beats.
    let swap = next.bass_swap.as_mut()?;
    swap.len_ms = swap.len_ms.min((2.0 * beat).round() as i64);
    swap.at_ms = hit - swap.len_ms;
    next.out_tail = None;
    next.reason += ", clearing the incoming fill for the roll";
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
    fn the_drop_path_leaves_a_recorded_fill_alone() {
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
        a.tail.as_mut().unwrap().parts[240..243].fill(28);
        assert!(moves::roll(&mut m.clone(), &a, &b, 500.0, false));
        assert!(!bright_finish(&m, &a, &b, 10_000));
        // A singer or chord in the first beat would be repeated too.
        for part in [BAND, VOICE] {
            let mut sung = a.clone();
            sung.tail.as_mut().unwrap().parts[part * Edge::LEVELS + 241] = 28;
            assert!(!moves::roll(&mut m.clone(), &sung, &b, 500.0, false));
        }
        m.in_start_ms = 2_000;
        m.in_delay_ms = 1_000;
        b.head.as_mut().unwrap().parts[50..55].fill(28);
        let clean = m.clone();
        assert!(!moves::roll(&mut m, &a, &b, 500.0, false));
        assert_eq!(m, clean, "no early cut after rejecting the roll");
        b.head.as_mut().unwrap().parts[50..55].fill(160);
        assert!(!bright_finish(&m, &a, &b, 10_000));
        b.head.as_mut().unwrap().highs[51..55].fill(42);
        assert!(bright_finish(&m, &a, &b, 10_000));
        assert!(!moves::roll(&mut m, &a, &b, 500.0, false));
    }

    /// Two tracks at 120 BPM with room for one bar of roll before the drop at 10 s.
    fn rolling() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let (m, mut a, mut b) = pair();
        a.bpm = 120.0;
        a.outro_bpm = 120.0;
        a.stability = 1.0;
        b.bpm = 120.0;
        b.stability = 1.0;
        a.outro_beats.push(Beat { at_ms: 48_000, downbeat: true, sure: true });
        a.outro_bars = (0..5).map(|i| BarProfile {
            start_ms: 42_000 + i * 2_000, pulse: 1.0, ..Default::default()
        }).collect();
        // A kick on the last bar's four beats, from 48 s.
        a.tail.as_mut().unwrap().parts[240..250].fill(28);
        (m, a, b)
    }

    #[test]
    fn a_roll_leaves_a_tune_that_returns_without_its_drums() {
        let (m, a, b) = rolling();
        let band = BAND * Edge::LEVELS;
        assert!(moves::roll(&mut m.clone(), &a, &b, 500.0, false));
        // The kick stops after a beat and the riff takes over, up to the drop.
        let mut back = a.clone();
        let parts = &mut back.tail.as_mut().unwrap().parts;
        parts[243..250].fill(80);
        parts[band + 243..band + 250].fill(32);
        let mut kept = m.clone();
        assert!(!moves::roll(&mut kept, &back, &b, 500.0, false));
        assert_eq!(kept, m, "the old song keeps its own ending and fade");
        let mut build = back.clone();
        let parts = &mut build.tail.as_mut().unwrap().parts;
        let bass = BASS * Edge::LEVELS;
        parts[bass + 240..bass + 250].fill(18);
        assert!(moves::roll(&mut m.clone(), &build, &b, 500.0, false), "the bass still carries the build");
        let voice = VOICE * Edge::LEVELS;
        build.tail.as_mut().unwrap().parts[voice + 243..voice + 250].fill(28);
        assert!(!moves::roll(&mut m.clone(), &build, &b, 500.0, false), "never roll over a returning voice");
        // The kick alone going quiet is what a roll fills.
        let mut bare = a.clone();
        bare.tail.as_mut().unwrap().parts[243..250].fill(80);
        assert!(moves::roll(&mut m.clone(), &bare, &b, 500.0, false));
        // So is a riff under a kick that carries on, or a single stab.
        let mut under = a.clone();
        under.tail.as_mut().unwrap().parts[band + 243..band + 250].fill(32);
        assert!(moves::roll(&mut m.clone(), &under, &b, 500.0, false));
        let mut stab = bare.clone();
        stab.tail.as_mut().unwrap().parts[band + 245..band + 247].fill(32);
        assert!(moves::roll(&mut m.clone(), &stab, &b, 500.0, false));
    }

    #[test]
    fn a_roll_hears_a_returning_tune_on_the_deck_clock() {
        let (mut m, _, mut b) = rolling();
        let part = BAND * Edge::LEVELS;
        let parts = &mut b.head.as_mut().unwrap().parts;
        parts[40..43].fill(28);
        parts[part + 43..part + 50].fill(32);
        assert!(lead_returns(&m, &b, true, 8_000.0, 500.0, 4));
        // Entering 2 s later, the same bar of the mix plays the song before it.
        m.in_delay_ms = 2_000;
        assert!(!lead_returns(&m, &b, true, 8_000.0, 500.0, 4));
        assert!(lead_returns(&m, &b, true, 10_000.0, 500.0, 4));
        // At nine tenths of the speed it arrives later still.
        m.in_delay_ms = 0;
        m.in_rates = vec![crate::types::Rate { at_ms: 0.0, speed: 0.9 }];
        let start = m.wall_of_in_song(8_000.0);
        assert!((start - 8_888.9).abs() < 1.0);
        assert!(lead_returns(&m, &b, true, start, 500.0 / 0.9, 4));
        b.head.as_mut().unwrap().parts.clear();
        assert!(!lead_returns(&m, &b, true, start, 500.0 / 0.9, 4), "no stems, no guess");
    }

    #[test]
    fn a_roll_can_replace_only_an_isolated_percussion_fill() {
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
        head.levels[46..50].fill(44);
        head.mids[46..50].fill(80);
        head.parts[42..50].fill(44);
        a.tail.as_mut().unwrap().parts[240..243].fill(28);
        for part in [BAND, BASS, VOICE] {
            let mut busy = b.clone();
            busy.head.as_mut().unwrap().parts[part * Edge::LEVELS + 48] = 40;
            let mut plain = m.clone();
            shape(&mut plain, &a, &busy, None);
            assert!(plain.roll.is_none());
        }
        m.bass_swap = Some(BassSwap { at_ms: 8_000, len_ms: 2_000, cut_hz: 180.0 });
        let mut early = b.clone();
        early.intro_beats[0].at_ms -= 30;
        let mut plain = m.clone();
        shape(&mut plain, &a, &early, None);
        assert!(plain.roll.is_none(), "the fill would still be muted on the recorded attack");
        early.intro_beats[0].at_ms += 28;
        let mut pickup = m.clone();
        shape(&mut pickup, &a, &early, None);
        assert!(pickup.roll.is_some(), "the recorded attack is inside the fully open window");
        shape(&mut m, &a, &b, None);
        let roll = m.roll.expect("the roll leads into the recorded downbeat");
        assert!(!roll.incoming && roll.solo_finish);
        assert_eq!(m.bass_swap.unwrap().at_ms, 9_000);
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
