//! Two records can lock while the first line competes with the old
//! riff for several bars. Try a different cue before cutting more EQ.

use super::{
    AutoMixSettings, BandMove, DeckEq, Found, Levels, Records, Room, STEP, TrackAnalysis,
    TransitionKind, TransitionPlan, VOICE, Window, db, ear, moves, step, takeover,
};
use super::super::{harmony_fit, sung_cut_s, warp};

mod guard;

struct Line {
    busy: usize,
    buried: usize,
    jump: f64,
    level: f64,
}

fn measure(r: &Records, m: &TransitionPlan, line: i64) -> Option<Line> {
    let band = Levels::ending(r.a, r.a.tail.as_ref()?.part(ear::BAND));
    let voice = Levels::starting(r.b.head.as_ref()?.part(VOICE));
    let [power, mid, high, incoming] = r.listen::<20>(m, line)?;
    let mut result = Line { busy: 0, buried: 0, jump: step(&power), level: db(&power) };
    for i in 0..power.len() {
        let t = line + i as i64 * STEP;
        if t >= m.out_fade_end_ms { break; }
        let x = m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        if voice.db(y, 1)? < r.b.lufs - 10.0 || band.db(x, 1)? < r.a.lufs - 7.0 { continue; }
        result.busy += 1;
        // The same 2 dB margin as the post-swap EQ check. Count the
        // competing notes separately, even if EQ softened their attack.
        if mid[i] + 2.0 * high[i] > 1.63 * incoming[i] { result.buried += 1; }
    }
    Some(result)
}

pub(super) fn keeps_ending(a: &TrackAnalysis, first: &TransitionPlan, other: &TransitionPlan) -> bool {
    let end = |m: &TransitionPlan| m.out_start_ms + m.out_held_ms().round() as i64;
    let from = end(other);
    let to = end(first).min(if a.silence_end_ms > 0 { a.silence_end_ms } else { a.duration_ms });
    if from >= to { return true; }
    if to - from > 10_000 || a.vocal_end_ms > from { return false; }
    let Some(tail) = a.tail.as_ref() else { return false };
    // A decaying chord can continue well past the last loud note.
    // Reject a new ending that would miss a returning riff or drum fill.
    [ear::BAND, ear::DRUMS].into_iter().all(|part| {
        let track = Levels::ending(a, tail.part(part));
        (from..to).step_by(STEP as usize).all(|t| track.db(t, 1).is_some_and(|db| db < a.lufs - 5.0))
    })
}

/// A sustained riff can mask a singer even with the mids turned down.
/// If the riff actually resolves a whole number of bars later, answer
/// that release instead. Keep the incoming cue and its tempo return.
pub(in super::super) fn resolve(
    m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool,
) -> Option<TransitionPlan> {
    let bend = m.bend?;
    if m.kind != TransitionKind::BeatMatched || m.in_delay_ms != 0 || m.in_fade_end_ms < 1_000
        || m.in_key.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.out_glide.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some()
        || m.out_unsung_from_ms.is_some() || m.out_tail.is_some() || m.opening.is_some()
        || m.held_back.is_some() || m.brake.is_some() || m.vocal_duck.is_some() || m.noise.is_some()
        || m.echo.is_some() || m.reverb.is_some() || m.room_tail_ms != 0 || m.mid_dip.is_some()
        || m.highs_in.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some()
        || a.exit_ms <= m.out_start_ms || a.vocal_end_ms > m.out_start_ms
        || a.vocals.iter().any(|v| v.end_ms > m.out_start_ms) || a.outro_stability < 0.75
        || !(70.0..=185.0).contains(&a.outro_bpm) || b.vocal_start_ms < m.in_start_ms
        || b.vocal_end_ms <= b.vocal_start_ms || b.vocal_start_ms > m.in_start_ms + 1_200 { return None; }
    let period = 60_000.0 / a.outro_bpm;
    let bar = period * f64::from(crate::automix::end_meter(a, a.outro_beats_per_bar));
    let bars = ((a.exit_ms - m.out_start_ms) as f64 / bar).round();
    let start = m.out_start_ms + (bars * bar).round() as i64;
    let beat = period.round() as i64;
    let end = m.duration_ms.min(a.silence_end_ms - start)
        .min(m.wall_of_out_song((room.out_dur - start) as f64).floor() as i64);
    if bars < 2.0 || start.abs_diff(a.exit_ms) > (beat / 4) as u64
        || end < bend.end_ms.max(8 * beat) || end > room.max_len
        || m.bass_swap?.at_ms < 3 * beat || m.out_fade_start_ms < 4 * beat { return None; }

    let tail = Levels::outro(a)?;
    if tail.db(start - 1_200, 5)? < a.lufs - 4.0 || tail.db(start + STEP, 5)? > a.lufs - 9.0 { return None; }
    for part in [ear::DRUMS, VOICE] {
        let stem = Levels::ending(a, a.tail.as_ref()?.part(part));
        if (start + STEP..start + end - STEP).step_by(STEP as usize).any(|t|
            stem.db(t, 1).is_none_or(|level| level > a.lufs - 10.0)) { return None; }
    }

    let records = Records::new(a, b, glide)?;
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let before = measure(&records, m, line)?;
    if before.busy < 6 || before.buried < 4 { return None; }
    let mut next = m.clone();
    next.out_start_ms = start;
    next.duration_ms = end;
    next.out_fade_end_ms = end;
    next.out_fade_start_ms = 4 * beat;
    next.in_fade_end_ms = line.clamp(STEP, beat);
    next.low_pass = None;
    next.high_pass = None;
    next.out_eq = None;
    next.in_eq = None;
    next.fader_ride = None;
    let swap = next.bass_swap.as_mut()?;
    swap.at_ms = 2 * beat;
    swap.len_ms = 2 * beat;
    let after = measure(&records, &next, line)?;
    // Two full bands can be several dB louder than the unmasked
    // voice. Bound the new level against the song as well as the mix.
    if after.buried * 2 > before.buried || after.level < before.level.max(f64::from(a.lufs)) - 6.0
        || after.jump > before.jump.max(6.0) || !keeps_ending(a, m, &next) { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason = "beat-matched, opening line after the last riff".into();
    Some(next)
}

pub(in super::super) fn retry(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings,
    original_tempos: Option<&(TransitionPlan, Option<Found>)>,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b, room) = (alternatives.a, alternatives.b, alternatives.room);
    let simple = |p: &TransitionPlan| p.bass_swap.is_some() && p.out_unsung_from_ms.is_none()
        && p.in_key.is_none() && p.in_loop.is_none() && p.out_loop.is_none() && p.roll.is_none()
        && p.held_back.is_none() && p.brake.is_none() && p.vocal_duck.is_none();
    if first.kind != TransitionKind::BeatMatched || first.out_glide.is_none() || !simple(first)
        || first.out_fade_end_ms - first.in_delay_ms < 18_000 || room.max_len <= 16_000 { return None; }
    let lead = moves::first_lead(b)?;
    let line = |p: &TransitionPlan| p.wall_of_in_song((lead - p.in_start_ms) as f64).round() as i64;
    let at = line(first);
    if lead <= first.in_start_ms || at > first.bass_swap?.at_ms + 500 || at + 5_000 > first.out_fade_end_ms { return None; }
    let records = Records::new(a, b, s.match_loudness)?;
    let before = measure(&records, first, at)?;
    if before.busy < 13 { return None; }

    // When both decks have to move substantially and most of the
    // opening line is buried, let the old tempo resolve on its own.
    let natural = before.buried >= 13 && (first.out_glide?.to - 1.0).abs() >= 0.04;
    if natural {
        // A sustained accompaniment that fits the new melody can be
        // the point of a mashup. Keep it when the groove also lifts.
        let fits = harmony_fit(&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony)?;
        if fits > 0.45 && super::lift(first, a, b, s.match_loudness)? > 0.0 { return None; }
    }
    // A forced bend and a buried line can both call for the same
    // recorded tempos. Recheck that plan even after spending the retry.
    let (mut other, found) = match (natural, original_tempos) {
        (true, Some((_, Some(_)))) => return None,
        (true, Some((plan, None))) => (plan.clone(), None),
        (true, None) => alternatives.try_mix(&AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() })?,
        (false, _) => alternatives.try_mix(&AutoMixSettings { max_transition_s: 16.0, ..s.clone() })?,
    };
    if !simple(&other) || other.in_start_ms > first.in_start_ms + 4_000 || other.in_start_ms + 1_000 > lead
        || other.out_fade_end_ms - other.out_fade_start_ms < 1_500
        || other.out_fade_end_ms - other.in_delay_ms < 5_000
        || !keeps_ending(a, first, &other) || sung_cut_s(&other, a, s.style) > sung_cut_s(first, a, s.style)
        || other.out_start_ms + (other.out_heard_ms(other.out_fade_start_ms as f64) as i64) < a.vocal_end_ms { return None; }
    if natural {
        if other.kind != TransitionKind::ReverbWash || other.in_fade_end_ms > line(&other)
            || other.in_start_ms > first.in_start_ms + STEP || other.in_start_ms > b.silence_start_ms + 1_000
            || found.is_some() { return None; }
        other.reason = "keeping the original tempos through the opening riff".into();
    } else {
        if other.kind != TransitionKind::BeatMatched || found.is_none() || warp::apart_s(&other, a, b) > 0.2 { return None; }
        // Start the handoff within one beat of the line, keeping the
        // final chord under it. The original verse may still be playing
        // when this EQ move starts, in which case leave it untouched.
        let hit = other.bass_swap?.at_ms;
        let start = hit - 2_400;
        if other.out_eq.is_some() || other.in_eq.is_some() || start < other.in_delay_ms
            || other.out_start_ms + (other.out_heard_ms(start as f64) as i64) < a.vocal_end_ms
            || other.out_fade_start_ms > line(&other) + 750 || other.out_fade_start_ms < line(&other) - 2_000
            || first.out_fade_start_ms - at < 3_000 { return None; }
        let window = Window { start_ms: start, end_ms: hit + STEP };
        other.out_eq = Some(DeckEq { mid: Some(BandMove { window, db: -5.0 }), ..DeckEq::default() });
        other.takeover_ms = takeover(&other, a, b).or(other.takeover_ms);
    }
    let after = measure(&records, &other, line(&other))?;
    if (natural && 2 * after.busy > before.busy) || after.buried > before.buried || after.jump > before.jump + 1.5
        || after.level > before.level + 3.0 || after.level < (before.level - 3.0).min(f64::from(a.lufs) - 6.0) { return None; }
    other.reason += ", clearing the first line after the riff";
    Some((other, found))
}

/// A single backing under a singer can sound like a remix. When two
/// bands also play at similar levels the words can disappear between
/// them. Count both kinds of overlap after the fader rides and EQ.
fn competing_parts(m: &TransitionPlan, records: &Records) -> Option<(i64, i64)> {
    let (a, b) = (records.a, records.b);
    let old = Levels::ending(a, a.tail.as_ref()?.part(ear::BAND));
    let band = Levels::starting(b.head.as_ref()?.part(ear::BAND));
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let gains = ear::faders(m, records.gain.sqrt());
    let mut singing = 0;
    let mut playing = 0;
    for t in (m.in_delay_ms..m.out_fade_end_ms).step_by(STEP as usize) {
        let t = (t + STEP / 2) as f64;
        let [left, right] = gains(t);
        if left[1] < 0.01 || right[1] < 0.01 { continue; }
        let x = m.out_start_ms + m.out_heard_ms(t).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(t).round() as i64;
        let riff = old.db(x - STEP / 2, 1)? - a.lufs + 20.0 * left[1].log10() as f32;
        if riff <= -12.0 { continue; }
        let trim = 20.0 * right[1].log10() as f32 - a.lufs;
        let competes = |db: f32| db + trim > -12.0 && (db + trim - riff).abs() < 8.0;
        if competes(voice.db(y - STEP / 2, 1)?) { singing += STEP; }
        if competes(band.db(y - STEP / 2, 1)?) { playing += STEP; }
    }
    Some((singing, playing))
}

/// A short answer is fine. A riff at the level of the singer for
/// another two seconds can hide a line even on a locked beat.
pub(in super::super) fn competition(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> f64 {
    if m.held_back.is_some() || m.out_unsung_from_ms.is_some() { return 0.0; }
    Records::new(a, b, glide).and_then(|r| competing_parts(m, &r))
        .map_or(0.0, |(voice, _)| ((voice - 3 * STEP) as f64 / 2_000.0).clamp(0.0, 1.0))
}

/// Even with the singers separated, the outgoing riff can still
/// obscure a word. At most three 200 ms blocks may compete.
pub(super) fn leaves_room(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> bool {
    let Some(records) = Records::new(a, b, glide) else { return false };
    competing_parts(m, &records).is_some_and(|(voice, _)| voice <= 3 * STEP)
}

/// If the short phrase cannot preserve both cues, keep the same beat
/// and exchange the lead instruments as the first line arrives.
fn pass_riff(first: &TransitionPlan, records: &Records, voice: i64) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let ride = first.fader_ride?;
    if ride.outgoing || ride.approach.is_some() || first.out_eq.is_some()
        || first.in_eq.is_some() || first.mid_dip.is_some() || first.highs_in.is_some()
        || !(65.0..=185.0).contains(&a.outro_bpm) || b.vocal_start_ms <= first.in_start_ms { return None; }
    let end_ms = first.wall_of_in_song((b.vocal_start_ms - first.in_start_ms) as f64).round() as i64;
    let four_beats = (240_000.0 / a.outro_bpm / first.out_ratio_at(end_ms as f64)).round() as i64;
    let start_ms = end_ms - four_beats;
    let old = first.out_start_ms + first.out_heard_ms(start_ms as f64).round() as i64;
    // If the singer enters after the ride, leave the pickup alone. The
    // old riff can still be at full volume just into the outgoing fade.
    let settled = ride.window.end_ms <= start_ms && first.in_fade_end_ms <= start_ms;
    if (!settled && ride.db > -6.0) || start_ms < first.in_delay_ms
        || end_ms > first.out_fade_start_ms + if settled { four_beats / 2 } else { 0 }
        || end_ms + 3_000 > first.out_fade_end_ms
        || old < a.vocal_end_ms || a.vocals.iter().any(|v| v.end_ms > old) { return None; }
    let window = Window { start_ms, end_ms };
    let mut next = first.clone();
    next.out_eq = Some(DeckEq {
        low: None, mid: Some(BandMove { window, db: if settled { -15.0 } else { -10.0 } }),
        high: Some(BandMove { window, db: -7.0 }),
    });
    if !settled {
        next.fader_ride = Some(crate::types::FaderRide { window, db: -5.0, ..ride });
    }
    let (remaining, _) = competing_parts(&next, records)?;
    if remaining * 2 > voice { return None; }
    let before = measure(records, first, end_ms)?;
    let after = measure(records, &next, end_ms)?;
    if after.level < before.level - 4.0 || after.jump > before.jump + 2.0
        || (settled && (before.buried < 4 || after.buried * 2 > before.buried)) { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason += ", passing the riff to the incoming singer";
    Some(next)
}

// Count the opening on the incoming clock, including the part the
// mixer reads at zero gain. Require the vocal cue and recorded voice
// to agree so a lone guitar attack cannot force a new arrangement.
fn muted_opening(m: &TransitionPlan, b: &TrackAnalysis) -> Option<i64> {
    if m.in_fade_start_ms < m.in_delay_ms + 2_000 || b.vocal_end_ms <= b.vocal_start_ms { return None; }
    let lead = moves::first_lead(b)?;
    if lead < m.in_start_ms || lead.abs_diff(b.vocal_start_ms) > 1_000 { return None; }
    // A single short tag over a percussion break should not pull a
    // full verse forward. Verify the voice continues past the attack.
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let active = (0..10).filter(|i| voice.db(lead - STEP / 2 + i * STEP, 1)
        .is_some_and(|db| db >= b.lufs - moves::LEAD_UNDER_DB)).count();
    if active < 4 { return None; }
    let wall = m.wall_of_in_song((lead - m.in_start_ms) as f64);
    (wall + 2_000.0 <= m.in_fade_start_ms as f64).then_some(lead)
}

pub(in super::super) fn separate_parts(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings, matched: Found,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b, room) = (alternatives.a, alternatives.b, alternatives.room);
    let clear = |p: &TransitionPlan| p.in_loop.is_none() && p.out_loop.is_none() && p.roll.is_none()
        && p.held_back.is_none() && p.out_unsung_from_ms.is_none() && p.vocal_duck.is_none() && p.in_key.is_none();
    if first.kind != TransitionKind::BeatMatched || !clear(first) || room.max_len <= 14_000
        || first.out_fade_end_ms - first.in_delay_ms <= 14_000 { return None; }
    // A closed fader hides the whole line from the overlap count.
    let muted = muted_opening(first, b);
    if muted.is_none() && first.out_fade_end_ms - first.in_delay_ms < 24_000 { return None; }
    let records = Records::new(a, b, s.match_loudness)?;
    let (voice, band) = competing_parts(first, &records)?;
    let mut shorter = || {
        let trial = AutoMixSettings { max_transition_s: if muted.is_some() { 10.0 } else { 14.0 }, ..s.clone() };
        let (mut next, found) = alternatives.try_mix(&trial)?;
        if let Some(lead) = muted {
            if next.in_start_ms > lead || next.in_fade_end_ms - next.in_fade_start_ms < 500 { return None; }
            let word = next.wall_of_in_song((lead - next.in_start_ms) as f64);
            // The outgoing band should resolve just before the answer,
            // without exposing a long stretch of bare backing.
            if word < next.in_fade_end_ms as f64 || !(0.0..=2_000.0).contains(&(word - next.out_fade_end_ms as f64))
                || (next.kind == TransitionKind::BeatMatched && warp::apart_s(&next, a, b) > 0.2) { return None; }
        }
        let minimum = if muted.is_some() { 3_000 } else { 5_000 };
        if !clear(&next) || !matches!(next.kind, TransitionKind::BeatMatched | TransitionKind::ReverbWash)
            || next.in_start_ms > first.in_start_ms + STEP || next.out_fade_end_ms - next.in_delay_ms < minimum
            || next.in_start_ms > b.vocal_start_ms || moves::enters_mid_line(b, next.in_start_ms as f64)
            || !keeps_ending(a, first, &next) || sung_cut_s(&next, a, s.style) > sung_cut_s(first, a, s.style)
            || moves::lead_overlap(&next, a, b) > 0.4 { return None; }
        // A shorter collision can still cover an entire word. Allow a
        // passing accent, provided the backing parts also stay separated.
        let (after, backing) = competing_parts(&next, &records)?;
        if after > 3 * STEP || backing > band { return None; }
        next.reason += ", clearing the backing before the first verse";
        Some((next, found))
    };
    if muted.is_some() { return shorter(); }
    if voice >= 3_000 && band >= 1_000 {
        if let Some(plan) = shorter() { return Some(plan); }
    } else if voice < 2_000 || band < 6_000 {
        return None;
    }
    pass_riff(first, &records, voice).map(|p| (p, Some(matched)))
}

/// A singer can lose a whole line to the other deck's instruments
/// even when the two singers never overlap. Compare the time masked
/// on each side, on the actual source clocks and after the EQ moves.
fn masked_ms(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<[i64; 2]> {
    if m.kind != TransitionKind::BeatMatched || m.out_unsung_from_ms.is_some() || m.held_back.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() { return None; }
    band_mask(m, a, b, glide)
}

fn band_mask(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> Option<[i64; 2]> {
    let records = Records::new(a, b, glide)?;
    let gains = ear::faders(m, records.gain.sqrt());
    let tail = a.tail.as_ref()?;
    let head = b.head.as_ref()?;
    let old = [VOICE, ear::BAND].map(|i| Levels::ending(a, tail.part(i)));
    let new = [VOICE, ear::BAND].map(|i| Levels::starting(head.part(i)));
    let mut time = [0, 0];
    // Measure both sources at the leveled outgoing reference. A riff
    // within 4 dB of a sung block can mask it even without a second voice.
    let floor = 10f64.powf(f64::from(a.lufs - 12.0) / 10.0);
    let masks = |voice: f64, band: f64| voice > floor && band >= voice * 0.4;
    for t in (m.in_delay_ms..m.out_fade_end_ms).step_by(STEP as usize) {
        let wall = (t + STEP / 2) as f64;
        let [l, r] = gains(wall);
        if l[1] < 0.1 || r[1] < 0.1 { continue; }
        let x = m.out_start_ms + m.out_heard_ms(wall).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(wall).round() as i64;
        if masks(old[0].power(x)? * l[1].powi(2), new[1].power(y)? * r[1].powi(2)) { time[0] += STEP; }
        if masks(new[0].power(y)? * r[1].powi(2), old[1].power(x)? * l[1].powi(2)) { time[1] += STEP; }
    }
    Some(time)
}

/// A held singer leaves the incoming band at full strength. Keep a
/// successful mashup unless the lock stretches a record substantially
/// or hands the bass over with most of a long vocal still to come.
fn forced_backing(m: &TransitionPlan, a: &TrackAnalysis) -> bool {
    if m.kind != TransitionKind::BeatMatched || m.out_unsung_from_ms.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some()
        || !m.held_back.is_some_and(|h| h.part == crate::types::Part::Voice) { return false; }
    let Some(swap) = m.bass_swap else { return false };
    let hit = swap.at_ms + swap.len_ms;
    let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms).max(0) as f64);
    (m.tempo_ratio - 1.0).abs() > 0.075
        || (last - hit as f64 >= 8_000.0 && 4.0 * (hit - m.in_delay_ms) as f64 <= last - m.in_delay_ms as f64)
}

/// When the sweep falls just short of the last syllable, borrow a
/// release from the quiet tail. Keep both cues and the tail's endpoint.
fn finish_filter(m: &mut TransitionPlan, a: &TrackAnalysis) {
    if m.kind != TransitionKind::FilterRide || m.out_glide.is_some() || m.bend.is_some()
        || !m.out_rates.is_empty() || m.out_loop.is_some() || m.brake.is_some() { return; }
    let last = a.vocal_end_ms - m.out_start_ms;
    if (1..=500).contains(&(last - m.out_fade_end_ms))
        && m.out_tail.is_some_and(|tail| tail.end_ms >= last + 4_000) {
        m.out_fade_start_ms = last;
        m.out_fade_end_ms = last + 2_000;
    }
}

/// A wash can hide a very quiet intro until the outgoing deck stops.
/// Check the next three seconds against this recording's own level.
/// Keep the original buildup when the replacement would strand the
/// listener in a passage more than 6 dB below the incoming song.
fn carries_exit(m: &TransitionPlan, b: &TrackAnalysis) -> bool {
    let Some(head) = Levels::intro(b) else { return false };
    let solo = m.in_start_ms + m.in_sample_ms(m.out_heard_until_ms()).round() as i64;
    head.db(solo, 3_000 / STEP).is_some_and(|db| db >= b.lufs - 6.0)
}

fn answer_line(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b) = (alternatives.a, alternatives.b);
    // Only the outgoing voice is reliable while the other one is removed.
    if !forced_backing(first, a) || band_mask(first, a, b, s.match_loudness)?[0] < 4_000 { return None; }
    let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
    let (mut next, found) = alternatives.try_mix(&natural)?;
    finish_filter(&mut next, a);
    if !matches!(next.kind, TransitionKind::FilterRide | TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || next.held_back.is_some() || next.out_unsung_from_ms.is_some() || next.in_key.is_some()
        || next.in_loop.is_some() || next.out_loop.is_some() || next.roll.is_some() || next.tempo_ratio != 1.0
        || next.in_start_ms > first.in_start_ms + STEP || moves::enters_mid_line(b, next.in_start_ms as f64)
        || next.in_fade_end_ms - next.in_fade_start_ms < 1_500 || next.out_fade_end_ms - next.in_delay_ms < 4_000
        || !keeps_ending(a, first, &next) || sung_cut_s(&next, a, s.style) > sung_cut_s(first, a, s.style)
        || moves::lead_overlap(&next, a, b) > 0.4 { return None; }
    if !carries_exit(&next, b) { return None; }
    let [old, new] = band_mask(&next, a, b, s.match_loudness)?;
    if old.max(new) > 2_000 { return None; }
    next.reason += ", answering the last line at original speed";
    Some((next, found))
}

pub(in super::super) fn trade_phrases(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b) = (alternatives.a, alternatives.b);
    if !matches!(alternatives.search, super::super::Search::Playback)
        || first.out_fade_end_ms - first.in_delay_ms < 18_000 || alternatives.room.max_len <= 14_000 { return None; }
    if first.held_back.is_some() { return answer_line(first, alternatives, s); }
    // Shorten the overlap without substituting a different entrance.
    // Moving the cue can lose a build that was answering the old phrase,
    // unless a longer run-up brings the same drop in after the last line.
    let before = masked_ms(first, a, b, s.match_loudness)?;
    if before[0].max(before[1]) < 4_000 { return None; }
    let shorter = AutoMixSettings { max_transition_s: 14.0, ..s.clone() };
    let (mut next, found) = alternatives.try_mix(&shorter)?;
    let moved = next.in_start_ms.abs_diff(first.in_start_ms) > STEP as u64;
    if (moved && !delays_drop(first, &next, a, b)) || next.in_fade_end_ms - next.in_delay_ms < 500
        || next.in_key.is_some_and(|k| k.semitones.abs() > 1.0)
        || !keeps_ending(a, first, &next) || sung_cut_s(&next, a, s.style) > sung_cut_s(first, a, s.style)
        || moves::lead_overlap(&next, a, b) > 0.4 || warp::apart_s(&next, a, b) > 0.2 { return None; }
    if moved { guard::hold_run_up(&mut next, a, b, s.match_loudness); }
    let [old, new] = masked_ms(&next, a, b, s.match_loudness)?;
    // The run-up still plays under the singer. Allow that only when it
    // replaces a much longer stretch under the whole band.
    let limit = if moved { (before[0] / 3).max(2_000) } else { 2_000 };
    if old.max(new) > limit { return None; }
    next.reason += ", separating a vocal line from the other band's riff";
    Some((next, found))
}

/// Whether `next` holds the drop of `first` back until the old singer
/// is about done. It has to start earlier in the new intro, so none of
/// it is lost, and leave the old song from the same place.
fn delays_drop(first: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let drop = |m: &TransitionPlan| m.bass_swap.map(|swap| {
        let hit = (swap.at_ms + swap.len_ms) as f64;
        (m.out_start_ms + m.out_heard_ms(hit).round() as i64, m.in_start_ms + m.in_sample_ms(hit).round() as i64)
    });
    let (Some((early, cue)), Some((exit, landing))) = (drop(first), drop(next)) else { return false };
    next.kind == TransitionKind::BeatMatched && cue.abs_diff(landing) <= STEP as u64
        && (b.silence_start_ms..first.in_start_ms).contains(&next.in_start_ms)
        && !moves::enters_mid_line(b, next.in_start_ms as f64)
        && next.out_start_ms.abs_diff(first.out_start_ms) <= STEP as u64
        && exit > early && a.vocal_end_ms - exit < 4_000
        && (next.tempo_ratio - first.tempo_ratio).abs() < 0.01
}

/// A forced lock can keep a fast drum pattern under the first line
/// even after a deep trim. Compare with a phrase at the original speeds
/// before accepting a large bend or a long overlap under a singer.
fn forced_over_voice(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    if m.kind != TransitionKind::BeatMatched || m.in_key.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.held_back.is_some()
        || !m.fader_ride.is_some_and(|r| !r.outgoing && r.db <= -6.0) { return false; }
    let Some(swap) = m.bass_swap else { return false };
    let hit = swap.at_ms + swap.len_ms;
    let entry = b.vocal_start_ms - m.in_start_ms;
    // Without a pickup the alternate fade would cover the opening word.
    if b.vocal_start_ms > 0 && (0..500).contains(&entry) { return false; }
    let old = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    let closing = a.vocal_end_ms > 0 && a.vocal_end_ms.abs_diff(old) <= 2_000;
    let singing = entry > 0 && entry as f64 <= m.in_sample_ms(hit as f64);
    let stretched = (m.tempo_ratio - 1.0).abs() > 0.075;
    (stretched && closing) || (singing && (stretched || m.out_fade_end_ms - hit >= 10_000))
}

/// A clean exit at the original speeds comes first. Failing that, keep
/// the blend and make room for the singer in the other deck's band.
/// This EQ change keeps the matched phrase and its score available to shuffle.
pub(in super::super) fn natural_exit(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings, found: Found,
) -> Option<(TransitionPlan, Option<Found>)> {
    if !matches!(alternatives.search, super::super::Search::Playback) { return None; }
    release(first, alternatives.a, alternatives.b, alternatives.room, s.match_loudness).map(|p| (p, None))
        .or_else(|| unforced_exit(first, alternatives, s, found.loose))
        .or_else(|| guard::protect(first, alternatives.a, alternatives.b, s.match_loudness)
            .or_else(|| guard::clear_line(first, alternatives.a, alternatives.b, s.match_loudness)).map(|p| (p, Some(found))))
}

/// A held singer does not remove a competing riff. When the old voice
/// resolves onto a sustained, drumless chord, use that chord to carry
/// the actual intro, at both songs' original pitches and speeds.
fn release(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool) -> Option<TransitionPlan> {
    let end = a.vocal_end_ms;
    let cue = m.in_start_ms;
    if m.kind != TransitionKind::BeatMatched || m.held_back?.part != crate::types::Part::Voice
        || m.out_loop.is_some() || m.in_loop.is_some() || m.roll.is_some() || m.out_unsung_from_ms.is_some()
        || end <= m.out_start_ms || end > room.out_dur || cue < 0 || cue > room.in_dur
        || cue.saturating_sub(b.silence_start_ms) > 2_000 || b.vocal_start_ms <= cue
        || b.vocal_end_ms <= b.vocal_start_ms || a.vocals.iter().any(|line| line.end_ms > end) {
        return None;
    }
    let swap = m.bass_swap?;
    let drop = swap.at_ms + swap.len_ms;
    let remaining = end - m.out_start_ms - m.out_heard_ms(drop as f64).round() as i64;
    let pickup = b.vocal_start_ms - cue;
    if remaining < 1_000 || !(2_000..=10_000).contains(&pickup)
        || (m.tempo_ratio - 1.).abs() < 0.05 && remaining < 3_000 {
        return None;
    }

    // Bring up the pickup over its first 60%, leaving its attack clearly
    // audible before the first word. Let the old chord ring out under it.
    let length = (pickup + 500).clamp(4_000, 8_000);
    if length > room.max_len || room.out_dur - end < length || room.in_dur - cue < length { return None; }
    let tail = Levels::outro(a)?;
    let start = tail.db(end, 5)? - a.lufs;
    let finish = tail.db(end + length - 1_000, 5)? - a.lufs;
    if start < -10.0 || finish > start - 2.0 || finish > -6.0 { return None; }
    for part in [VOICE, ear::DRUMS] {
        let stem = Levels::ending(a, a.tail.as_ref()?.part(part));
        for offset in (STEP..length - 2 * STEP).step_by(STEP as usize) {
            if stem.db(end + offset, 2)? > a.lufs - 10.0 { return None; }
        }
    }
    let mut next = super::super::blank(TransitionKind::MixRampFade, end, cue, length, "letting the last line resolve into the original intro".into());
    next.in_fade_end_ms = pickup * 3 / 5;
    next.in_gain_db = m.in_gain_db;
    next.out_gain_db = m.out_gain_db;
    if !keeps_ending(a, m, &next) { return None; }
    let record = Records::new(a, b, glide)?;
    let [power, ..] = record.listen::<45>(&next, 0)?;
    // A soft pickup may breathe, but it must sustain the departing chord.
    // Reject a hole or a sharp rebound as the new rhythm arrives.
    let level = |x: &[f64]| db(x) - f64::from(a.lufs);
    if power.windows(5).any(|x| level(x) < -18.0 || level(x) > 6.0)
        || power.windows(6).any(|x| level(&x[3..]) - level(&x[..3]) > 12.0) { return None; }
    next.takeover_ms = takeover(&next, a, b);
    Some(next)
}

fn unforced_exit(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings, loose: bool,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b) = (alternatives.a, alternatives.b);
    if !loose || !forced_over_voice(first, a, b) { return None; }
    let style = crate::types::MixStyle::ShortBlend;
    let trial = AutoMixSettings {
        style, max_transition_s: s.max_transition_s.min(style.longest_s() as f32),
        max_tempo_change_pct: s.max_tempo_change_pct.min(style.tempo_pct()), ..s.clone()
    };
    let (mut next, found) = alternatives.try_mix(&trial)?;
    // Preserve the entrance and the last phrase. A different tempo lock
    // would need its own drift and pitch checks, so only take a clean exit.
    if !matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade
        | TransitionKind::FilterRide | TransitionKind::BeatlessBlend)
        || next.tempo_ratio != 1.0 || next.in_key.is_some()
        || next.in_start_ms.abs_diff(first.in_start_ms) > 500
        || next.in_fade_end_ms - next.in_fade_start_ms < 500 || next.out_fade_end_ms - next.in_delay_ms < 2_000
        || next.out_start_ms + next.out_fade_end_ms < first.out_start_ms + first.out_fade_end_ms
        || !keeps_ending(a, first, &next) || sung_cut_s(&next, a, s.style) > sung_cut_s(first, a, s.style)
        || moves::lead_overlap(&next, a, b) > 0.4 { return None; }
    next.reason += ", leaving the vocal at its natural tempo";
    Some((next, found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Edge;

    #[test]
    fn quiet_pickup_needs_to_build_before_the_outgoing_tail_ends() {
        let mut b = TrackAnalysis {
            lufs: -14.0, head: Some(Edge { levels: vec![56; Edge::LEVELS], ..Edge::default() }),
            ..Default::default()
        };
        let mut m = crate::automix::plan::blank(TransitionKind::FilterRide, 60_000, 2_000, 14_000, String::new());
        m.out_fade_end_ms = 8_000;
        m.out_fade_start_ms = 7_000;
        m.in_delay_ms = 1_000;
        b.head.as_mut().unwrap().levels[75..90].fill(32);
        assert!(!carries_exit(&m, &b));
        m.out_tail = Some(crate::types::Tail { db: -12.0, end_ms: 14_000 });
        assert!(carries_exit(&m, &b));
        b.head = None;
        assert!(!carries_exit(&m, &b));
    }

    #[test]
    fn muting_the_new_singer_does_not_clear_the_incoming_riff() {
        use crate::types::{BassSwap, HeldBack, Part};
        let a = TrackAnalysis { vocal_end_ms: 85_000, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 60_000, 0, 30_000, String::new());
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 12_000, at_ms: 19_000, db: -60.0 });
        m.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 2_000, cut_hz: 180.0 });
        assert!(forced_backing(&m, &a));
        m.bass_swap.as_mut().unwrap().at_ms = 9_000;
        assert!(!forced_backing(&m, &a));
        // A delayed deck must be judged from its actual entrance.
        m.in_delay_ms = 8_000;
        assert!(forced_backing(&m, &a));
        m.in_delay_ms = 0;
        m.tempo_ratio = 1.08;
        assert!(forced_backing(&m, &a));
        m.held_back.as_mut().unwrap().part = Part::Drums;
        assert!(!forced_backing(&m, &a));
    }

    #[test]
    fn filter_release_can_borrow_tail_time_without_moving_either_song() {
        let a = TrackAnalysis { vocal_end_ms: 66_600, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::FilterRide, 60_000, 400, 13_800, String::new());
        m.out_fade_start_ms = 5_600;
        m.out_fade_end_ms = 6_300;
        m.out_tail = Some(crate::types::Tail { db: -12.0, end_ms: 9_000 });
        finish_filter(&mut m, &a);
        assert_eq!(m.out_fade_end_ms, 6_300);
        m.out_tail.as_mut().unwrap().end_ms = m.duration_ms;
        let length = m.out_held_ms();
        finish_filter(&mut m, &a);
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (6_600, 8_600));
        assert_eq!((m.out_start_ms, m.in_start_ms, m.out_held_ms()), (60_000, 400, length));
    }

    #[test]
    fn forced_match_checks_the_vocal_on_the_playing_deck() {
        let mut a = TrackAnalysis::default();
        let mut b = TrackAnalysis { vocal_start_ms: 10_000, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 60_000, 1_000, 22_000, String::new());
        m.in_delay_ms = 2_000;
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 11_500, len_ms: 500, cut_hz: 180.0 });
        m.fader_ride = Some(crate::types::FaderRide {
            outgoing: false, approach: None, window: Window { start_ms: 8_000, end_ms: 11_500 }, db: -6.0,
        });
        assert!(forced_over_voice(&m, &a, &b));
        m.in_delay_ms += 2_000;
        assert!(!forced_over_voice(&m, &a, &b));
        m.tempo_ratio = 1.09;
        a.vocal_end_ms = 71_500;
        assert!(forced_over_voice(&m, &a, &b));
        b.vocal_start_ms = m.in_start_ms + 100;
        assert!(!forced_over_voice(&m, &a, &b));
        b.vocal_start_ms = 10_000;
        m.fader_ride = None;
        assert!(!forced_over_voice(&m, &a, &b));
    }

    #[test]
    fn both_singers_need_room_even_when_their_lines_do_not_overlap() {
        let n = Edge::LEVELS;
        let edge = |part: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            Edge { parts, ..Edge::default() }
        };
        let mut a = TrackAnalysis { duration_ms: 60_000, lufs: -12., tail: Some(edge(VOICE)), ..Default::default() };
        let mut b = TrackAnalysis { duration_ms: 60_000, lufs: -12., head: Some(edge(ear::BAND)), ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.out_fade_start_ms = 18_000;
        m.in_fade_end_ms = 2_000;
        let [old, new] = masked_ms(&m, &a, &b, false).unwrap();
        assert!(old >= 16_000 && new == 0);
        std::mem::swap(&mut a.tail, &mut b.head);
        assert_eq!(masked_ms(&m, &a, &b, false), Some([0, old]));
        m.out_eq = Some(DeckEq { mid: Some(BandMove {
            window: Window { start_ms: 0, end_ms: 1_000 }, db: -12.0,
        }), ..Default::default() });
        // Two blocks compete while the incoming voice fades up and
        // the outgoing midrange is still being lowered.
        assert_eq!(masked_ms(&m, &a, &b, false), Some([0, 2 * STEP]));
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 4_000;
        // A 12 dB cut can still mask the first quiet syllable.
        assert_eq!(masked_ms(&m, &a, &b, false), Some([0, STEP]));
        m.out_eq.as_mut().unwrap().mid.as_mut().unwrap().db = -18.0;
        assert_eq!(masked_ms(&m, &a, &b, false), Some([0, 0]));
        a.tail = None;
        assert_eq!(masked_ms(&m, &a, &b, false), None);
    }

    #[test]
    fn silent_read_ahead_does_not_count_as_hearing_the_first_word() {
        let n = Edge::LEVELS;
        let mut edge = Edge { levels: vec![30; n], parts: vec![160; 4 * n], ..Default::default() };
        edge.parts[VOICE * n + 25..VOICE * n + 30].fill(28);
        let mut song = TrackAnalysis { head: Some(edge), lufs: -12., vocal_start_ms: 5_000, vocal_end_ms: 24_000, ..Default::default() };
        let mut m = super::super::super::blank(TransitionKind::BeatMatched, 30_000, 500, 18_000, String::new());
        m.in_delay_ms = 1_000;
        m.in_fade_start_ms = 9_000;
        assert_eq!(muted_opening(&m, &song), Some(5_100));
        m.in_fade_start_ms = 6_000;
        assert_eq!(muted_opening(&m, &song), None);
        m.in_fade_start_ms = 9_000;
        song.vocal_start_ms = 13_000;
        assert_eq!(muted_opening(&m, &song), None);
        song.vocal_start_ms = 5_000;
        song.head.as_mut().unwrap().parts[VOICE * n + 28..VOICE * n + 30].fill(160);
        assert_eq!(muted_opening(&m, &song), None, "one short tag");
    }

    #[test]
    fn handing_over_the_riff_must_not_erase_the_last_line() {
        let n = Edge::LEVELS;
        let edge = |part: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            Edge { parts, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, outro_bpm: 120.0, tail: Some(edge(ear::BAND)), ..Default::default()
        };
        let mut head = edge(VOICE);
        head.parts[VOICE * n..VOICE * n + 60].fill(160);
        let b = TrackAnalysis { head: Some(head), vocal_start_ms: 12_000, lufs: -12.0, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 25_000;
        m.in_fade_end_ms = 4_000;
        m.fader_ride = Some(crate::types::FaderRide {
            db: -9.0, outgoing: false, approach: None, window: Window { start_ms: 11_000, end_ms: 14_000 },
        });
        let try_it = |a: &TrackAnalysis| {
            let records = Records::new(a, &b, false)?;
            pass_riff(&m, &records, competing_parts(&m, &records)?.0)
        };
        let next = try_it(&a).unwrap();
        assert_eq!(next.out_eq.unwrap().mid.unwrap().window.end_ms, 12_000);
        assert_eq!(next.fader_ride.unwrap().window.end_ms, 12_000);
        assert_eq!((next.in_start_ms, next.out_start_ms), (m.in_start_ms, m.out_start_ms));
        a.vocal_end_ms = 41_000;
        assert!(try_it(&a).is_none());

        // A completed pickup boost must not become a new cut when
        // the opening line lands just inside a long outgoing fade.
        a.vocal_end_ms = 39_000;
        m.out_fade_start_ms = 11_800;
        let ride = m.fader_ride.as_mut().unwrap();
        ride.window = Window { start_ms: 3_000, end_ms: 4_000 };
        ride.db = 3.0;
        let records = Records::new(&a, &b, false).unwrap();
        let voice = competing_parts(&m, &records).unwrap().0;
        let next = pass_riff(&m, &records, voice).unwrap();
        assert_eq!(next.fader_ride, m.fader_ride);
        assert_eq!(next.out_eq.unwrap().mid.unwrap().window.end_ms, 12_000);
        assert!(competing_parts(&next, &records).unwrap().0 <= voice / 2);
    }

    #[test]
    fn a_solo_over_a_riff_is_different_from_two_bands_and_a_singer() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Edge::default() };
        tail.parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        let mut head = Edge { parts: vec![160; 4 * n], ..Edge::default() };
        head.parts[VOICE * n..(VOICE + 1) * n].fill(24);
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: Some(tail), ..Default::default() };
        let mut b = TrackAnalysis { head: Some(head), lufs: -12.0, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 26_000;
        m.in_fade_end_ms = 2_000;
        let (lead, band) = competing_parts(&m, &Records::new(&a, &b, false).unwrap()).unwrap();
        assert_eq!(competition(&m, &a, &b, false), 1.0);
        let mut instrumental = b.clone();
        let parts = &mut instrumental.head.as_mut().unwrap().parts;
        parts[VOICE * n..].fill(160);
        parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.0, "a long instrumental blend is fine");
        instrumental.head.as_mut().unwrap().parts[VOICE * n + 20..VOICE * n + 23].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.0, "a short pickup can overlap");
        instrumental.head.as_mut().unwrap().parts[VOICE * n + 20..VOICE * n + 28].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.5);
        assert!(lead > 20_000 && band == 0);
        assert!(!leaves_room(&m, &a, &b, false));
        b.head.as_mut().unwrap().parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        assert_eq!(competing_parts(&m, &Records::new(&a, &b, false).unwrap()), Some((lead, lead)));
        m.out_eq = Some(DeckEq {
            mid: Some(BandMove { window: Window { start_ms: 0, end_ms: 2_000 }, db: -15.0 }),
            ..Default::default()
        });
        let (lead, band) = competing_parts(&m, &Records::new(&a, &b, false).unwrap()).unwrap();
        assert!(lead <= 2_000 && band <= 2_000);
        m.out_eq.as_mut().unwrap().mid.as_mut().unwrap().window.end_ms = 200;
        assert!(leaves_room(&m, &a, &b, false));
        b.head.as_mut().unwrap().parts.clear();
        assert!(!leaves_room(&m, &a, &b, false));
        assert!(competing_parts(&m, &Records::new(&a, &b, false).unwrap()).is_none());
    }

    #[test]
    fn a_longer_run_up_may_only_delay_the_same_drop() {
        let song = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, vocal_end_ms: 47_000, ..Default::default() };
        let mut first = super::super::super::blank(TransitionKind::BeatMatched, 20_000, 6_000, 26_000, String::new());
        first.bass_swap = Some(crate::types::BassSwap { at_ms: 5_800, len_ms: 200, cut_hz: 180.0 });
        let mut next = first.clone();
        next.in_start_ms = 1_000;
        next.in_delay_ms = 15_000;
        next.bass_swap.as_mut().unwrap().at_ms = 25_800;
        let check = |change: &dyn Fn(&mut TransitionPlan)| {
            let mut next = next.clone();
            change(&mut next);
            delays_drop(&first, &next, &song, &song)
        };
        assert!(check(&|_| ()));
        assert!(!check(&|m| m.in_delay_ms = 10_000), "a later drop");
        assert!(!check(&|m| (m.in_start_ms, m.in_delay_ms) = (7_000, 21_000)), "a shorter intro");
        assert!(!check(&|m| m.out_start_ms -= 4_000), "another phrase of the old song");
        assert!(!check(&|m| m.tempo_ratio = 1.02), "another tempo");
        assert!(!check(&|m| (m.in_delay_ms, m.bass_swap.as_mut().unwrap().at_ms) = (9_000, 19_800)), "most of the line is still to come");
        // Nobody has listened to this opening, and a line runs across the earlier cue.
        let line = |start_ms, end_ms| TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms, end_ms }], ..song.clone() };
        assert!(!delays_drop(&first, &next, &song, &line(0, 5_000)));
        assert!(delays_drop(&first, &next, &song, &line(1_000, 5_000)));
    }

    #[test]
    fn a_buried_line_can_use_the_tempo_trial_already_paid_for() {
        use crate::automix::plan::{Alternatives, Search, blank};
        use crate::types::{BassSwap, Glide};
        let n = Edge::LEVELS;
        let edge = |part: usize, note: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            let mut harmony = vec![0.0; 12];
            harmony[note] = 1.0;
            Edge { parts, harmony, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: Some(edge(ear::BAND, 0)), ..Default::default() };
        let mut head = edge(VOICE, 1);
        head.parts[VOICE * n..VOICE * n + 25].fill(160);
        let b = TrackAnalysis { head: Some(head), tail: None, ..a.clone() };
        let s = AutoMixSettings { max_transition_s: 20.0, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), 60_000, 60_000, &s);
        let mut trials = Alternatives::new(&a, &b, room, Search::Spent);
        let mut first = blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        first.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.94 });
        first.bass_swap = Some(BassSwap { at_ms: 6_000, len_ms: 200, cut_hz: 180.0 });
        first.out_fade_start_ms = 15_000;
        first.in_fade_end_ms = 2_000;
        let mut wash = blank(TransitionKind::ReverbWash, 55_000, 0, 5_000, String::new());
        wash.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 200, cut_hz: 180.0 });
        wash.in_fade_end_ms = 2_000;
        wash.out_fade_start_ms = 3_000;
        assert!(retry(&first, &mut trials, &s, None).is_none());
        let (plan, _) = retry(&first, &mut trials, &s, Some(&(wash, None))).unwrap();
        assert_eq!(plan.kind, TransitionKind::ReverbWash);
    }

    #[test]
    fn opening_words_can_be_buried_even_when_only_one_singer_is_present() {
        let n = Edge::LEVELS;
        let edge = |part: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            Edge { parts, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, tail: Some(edge(ear::BAND)), ..Default::default()
        };
        let b = TrackAnalysis { head: Some(edge(VOICE)), tail: None, ..a.clone() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.out_fade_start_ms = 15_000;
        m.in_fade_end_ms = 2_000;
        let line = |a: &TrackAnalysis, m: &TransitionPlan| measure(&Records::new(a, &b, false)?, m, 5_000);
        let full = line(&a, &m).unwrap();
        assert_eq!((full.busy, full.buried), (20, 20));
        m.out_fade_start_ms = 3_000;
        m.out_fade_end_ms = 5_000;
        assert_eq!(line(&a, &m).unwrap().busy, 0);
        m.out_fade_start_ms = 15_000;
        m.out_fade_end_ms = 20_000;
        a.tail = Some(edge(ear::DRUMS));
        assert_eq!(line(&a, &m).unwrap().busy, 0);
        a.tail.as_mut().unwrap().parts.clear();
        assert!(line(&a, &m).is_none());
    }

    #[test]
    fn closing_chord_can_decay_but_the_last_fill_and_word_must_play() {
        let n = Edge::LEVELS;
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 60_000, lufs: -12.0,
            tail: Some(Edge { parts: vec![160; 4 * n], ..Edge::default() }), ..Default::default()
        };
        let first = crate::automix::plan::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        let mut other = first.clone();
        other.out_fade_end_ms = 14_000;
        other.out_fade_start_ms = 9_000;
        assert!(keeps_ending(&a, &first, &other));
        for part in [ear::DRUMS, ear::BAND] {
            let at = (part + 1) * n - 13;
            a.tail.as_mut().unwrap().parts[at] = 26;
            assert!(!keeps_ending(&a, &first, &other));
            a.tail.as_mut().unwrap().parts[at] = 160;
        }
        a.vocal_end_ms = 55_000;
        assert!(!keeps_ending(&a, &first, &other));
        a.vocal_end_ms = 0;
        a.tail = None;
        assert!(!keeps_ending(&a, &first, &other));
    }
}
