use super::entry::{bass_remaining, bass_share};
use super::lead::count_in;
use super::{Levels, STEP};
use crate::automix::mixer::{deck_gains, ROOM_TAIL_MS};
use crate::automix::plan::{Room, sings_after, sings_before};
use crate::types::{DeckEq, FaderRide, Opening, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// A cue in the rest between two notes stacks the opening on the
/// returning chord. Start on the 400 ms of sound before the rest,
/// keeping the outgoing endpoint and the first word on each deck.
pub(super) fn catch_answer(m: &mut TransitionPlan, tail: &Levels, a: &TrackAnalysis, before: f32, room: Room) -> bool {
    let at = m.out_start_ms;
    let lead = 1400;
    if m.kind != TransitionKind::MixRampFade || m.in_delay_ms != 0 || m.in_fade_start_ms != 0
        || m.out_tail.is_some() || m.vocal_duck.is_some() || m.mid_dip.is_some() || m.highs_in.is_some()
        || m.duration_ms + lead > room.max_len || m.in_start_ms + m.duration_ms + lead > room.in_dur
        || at - lead < a.silence_start_ms || sings_after(a, (at - lead) as f64) {
        return false;
    }
    let (Some(note), Some(rest), Some(next)) = (tail.db(at - lead, 2), tail.db(at - 1000, 5), tail.db(at + 400, 5)) else { return false };
    if rest >= -32.0 || rest + 8.0 >= before.min(note) || next <= rest + 6.0 {
        return false;
    }
    m.out_start_ms -= lead;
    m.out_fade_end_ms += lead;
    m.duration_ms += lead;
    true
}

/// A short answer in a quiet coda can be speech that the pitch
/// tracker missed. When another sustained phrase follows, leave
/// the answer clear of the incoming singer. Both cues stay intact.
pub(super) fn leave_answer_clear(m: &mut TransitionPlan, tail: &Levels, b: &TrackAnalysis, before: f32) {
    if !sings_before(b, (m.in_start_ms + 800) as f64) || m.out_fade_start_ms != 0
        || m.in_high_pass.is_some() || m.in_low_pass.is_some() || m.in_fade_end_ms <= 0 {
        return;
    }
    let latest = (m.duration_ms - m.in_fade_end_ms).min(m.out_fade_end_ms - 1000).min(6000);
    for t in (2000..=latest).step_by(STEP as usize) {
        let at = m.out_start_ms + t;
        let (Some(rest), Some(reply)) = (tail.db(at - 2000, 4), tail.db(at - 600, 3)) else { break };
        if rest > before - 4.0 || reply < before + 3.0 {
            continue;
        }
        m.in_delay_ms = t;
        m.in_fade_start_ms = t;
        m.in_fade_end_ms += t;
        m.out_fade_start_ms = t;
        if let Some(swap) = &mut m.bass_swap {
            swap.at_ms += t;
        }
        break;
    }
}

/// Start the reverb send early enough to catch the last
/// chord. The opening, faders, filters and handoff keep their timing.
pub(super) fn prime(m: &mut TransitionPlan, tail: &Levels, a: &TrackAnalysis, room: Room) -> bool {
    let wash = m.kind == TransitionKind::ReverbWash && m.in_delay_ms <= 1000;
    let gap = matches!(m.kind, TransitionKind::FilterRide | TransitionKind::MixRampFade) && m.in_delay_ms == 0;
    if !(wash || gap) || m.vocal_duck.is_some() || m.highs_in.is_some() || m.out_tail.is_some() || m.mid_dip.is_some() {
        return false;
    }
    let at = m.out_start_ms;
    let lead = (room.max_len - m.duration_ms).min(if wash { 1000 } else { 1400 }).min(at - a.silence_start_ms);
    if lead < 1000 {
        return false;
    }
    let Some(note) = tail.db(at - lead, 5) else { return false };
    if !wash && tail.db(at - lead - 1000, 5).is_none_or(|db| db <= note - 5.0) {
        return false;
    }
    if wash {
        if tail.db(at + 400, 3).is_none_or(|rest| rest > note - 10.0) {
            return false;
        }
    } else {
        let (Some(rest), Some(next)) = (tail.db(at, 5), tail.db(at + 1400, 5)) else { return false };
        if rest + 7.0 > note.min(next) {
            return false;
        }
    }
    preroll(m, lead);
    if let Some(r) = &mut m.reverb {
        r.send.start_ms = 0;
    }
    true
}

/// Open the mixer earlier without moving the music or its automation.
pub(super) fn preroll(m: &mut TransitionPlan, lead: i64) {
    m.out_start_ms -= lead;
    m.duration_ms += lead;
    m.in_delay_ms += lead;
    m.out_fade_start_ms += lead;
    m.out_fade_end_ms += lead;
    m.in_fade_start_ms += lead;
    m.in_fade_end_ms += lead;
    if let Some(ride) = &mut m.fader_ride {
        for w in [Some(&mut ride.window), ride.approach.as_mut()].into_iter().flatten() {
            w.start_ms += lead;
            w.end_ms += lead;
        }
    }
    match &mut m.opening {
        Some(Opening::Pickup { end_ms, .. }) => *end_ms += lead,
        Some(Opening::Lead { window, .. }) => {
            window.start_ms += lead;
            window.end_ms += lead;
        }
        _ => {}
    }
    for s in [&mut m.low_pass, &mut m.high_pass, &mut m.in_low_pass, &mut m.in_high_pass].into_iter().flatten() {
        s.start_ms += lead;
        s.end_ms += lead;
    }
    if let Some(s) = &mut m.bass_swap {
        s.at_ms += lead;
    }
    if let Some(d) = &mut m.held_back {
        d.at_ms += lead;
    }
    let bands = [&mut m.out_eq, &mut m.in_eq].into_iter().flatten().flat_map(DeckEq::windows_mut);
    let sends = [m.reverb.as_mut().map(|r| &mut r.send), m.noise.as_mut().map(|n| &mut n.window)].into_iter().flatten();
    for w in bands.chain(sends) {
        w.start_ms += lead;
        w.end_ms += lead;
    }
}

/// A loud chord can return just as the other deck finishes opening.
/// Lower it gently during the preceding rest.
pub(super) fn returning_chord(m: &TransitionPlan, tail: &Levels, before: f32) -> Option<FaderRide> {
    let at = m.in_fade_end_ms;
    if at < 1200 || at > m.out_fade_start_ms {
        return None;
    }
    let cue = m.out_start_ms + at;
    let (rest, hit) = (tail.db(cue - 1200, 5)?, tail.db(cue, 5)?);
    if hit <= rest + 12.0 || hit <= before + 5.0 {
        return None;
    }
    let window = Window { start_ms: at - 900, end_ms: at + 100 };
    Some(FaderRide { approach: None, outgoing: true, window, db: -(hit - before - 3.0).min(4.0) })
}

/// A delayed fade can hand over both the bass and the midrange
/// before a quiet pickup has built up. Keep the last chord until the
/// band comes in, within the time already reserved for its tail.
pub(super) fn hold_through_pickup(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, head: &Levels, before: f32) {
    let Some(tail) = m.out_tail else { return };
    let from = m.in_delay_ms;
    if m.kind != TransitionKind::MixRampFade || from <= 0 || m.out_fade_start_ms != from
        || sings_after(a, (m.out_start_ms + from) as f64) || !b.vocals.is_empty()
        || head.db(m.in_start_ms, 7).is_none_or(|db| db > before - 16.0) {
        return;
    }
    let Some(dt) = (1400..=2800).step_by(STEP as usize).find(|&dt| head.db(m.in_start_ms + dt, 3).is_some_and(|db| db > before - 6.0)) else { return };
    // The attack can fall in the last of the three blocks. Hold
    // through the first two, leaving room for the tail to decay.
    let attack = from + dt + 2 * STEP;
    let shift = (attack - from).min(tail.end_ms - m.out_fade_end_ms - STEP);
    if shift > 0 {
        // There is no competing midrange during the quiet pickup.
        // Leave the last chord intact until the fader hands it over.
        if m.mid_dip.is_some_and(|d| d.window.start_ms >= from && d.window.end_ms <= attack) {
            m.mid_dip = None;
        }
        m.out_fade_start_ms += shift;
        m.out_fade_end_ms += shift;
        if let Some(swap) = &mut m.bass_swap {
            swap.at_ms = swap.at_ms.max((attack - swap.len_ms / 2).min(m.out_fade_end_ms - swap.len_ms));
        }
    }
}

/// Catch a last note already fading away. Even when the handoff is
/// shorter than a second, keep the next singer after the last word.
pub(super) fn catch_last_note(m: &mut TransitionPlan, tail: &Levels, head: &Levels, before: f32, room: Room, a: &TrackAnalysis) -> bool {
    let lead = 800.min(room.max_len - m.duration_ms).min(m.out_start_ms - a.silence_start_ms);
    if m.kind != TransitionKind::MixRampFade || lead < 500 || m.in_fade_start_ms != 0 || m.in_delay_ms != 0
        || m.vocal_duck.is_some() || m.highs_in.is_some() || m.out_tail.is_some() || m.mid_dip.is_some()
        || tail.db(m.out_start_ms, 2).is_none_or(|db| db >= before - 9.0)
        || head.db(m.in_start_ms, 4).is_none_or(|db| db <= before - 6.0) {
        return false;
    }
    m.in_fade_end_ms = m.in_fade_end_ms.min(300);
    preroll(m, lead);
    true
}

/// Forecast the largest rise across adjacent seconds, including the
/// last second before the incoming deck opens. Use the same faders and
/// song clocks as playback. A louder second beat can rule out a ramp
/// that would sound fine over a steady intro.
fn opening_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, bass: f64) -> f64 {
    let gains = deck_gains(m);
    let at = m.in_heard_ms();
    let mut power = [0.0; 10];
    let mut peak = 1.0_f64;
    for dt in (-900..5500).step_by(STEP as usize) {
        let t = at + dt;
        let wall = t.max(0) as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + if t < 0 { t } else { m.out_heard_ms(wall) as i64 };
        let mut sum = x * x * tail.power(out).unwrap_or_default();
        if dt >= 0 {
            let time = m.in_start_ms + m.in_sample_ms(wall) as i64;
            let Some(level) = head.power(time) else { break };
            let high = bass_remaining(m, t, x, bass);
            sum += y * y * high * level;
        }
        power.rotate_left(1);
        power[9] = sum;
        if dt >= 900 {
            let prior = power[..5].iter().sum::<f64>().max(5e-6);
            peak = peak.max(power[5..].iter().sum::<f64>() / prior);
        }
    }
    peak
}

/// If the last note has already faded, an equal-power opening
/// spends most of its level change on the first beat. Start near
/// the actual note and spread the climb over the next few beats.
pub(super) fn shape_opening(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels, head: &Levels) {
    let at = m.in_heard_ms();
    if m.in_fade_start_ms != at || m.in_fade_end_ms <= at || m.in_loop.is_some() || m.brake.is_some()
        || m.in_high_pass.is_some() || m.in_low_pass.is_some() || !b.vocals.is_empty() || !a.vocals.is_empty()
        || !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash | TransitionKind::BeatMatched) {
        return;
    }
    let cue = m.out_start_ms + m.out_heard_ms(at as f64).round() as i64;
    let start = m.in_start_ms + m.in_song_ms(at as f64).round() as i64;
    let Some(last) = tail.db(cue - 1000, 5) else { return };
    if at == m.in_delay_ms && !m.kind.beat_matched() && m.tempo_ratio == 1.0 && !sings_after(a, cue as f64)
        && m.vocal_duck.is_none_or(|d| d.until_ms <= at) && m.in_rates.is_empty() && m.bend.is_none() {
        let pickup = count_in(head, start, last, sings_before(b, (start + 1200) as f64));
        if let Some((lift_db, end_ms)) = pickup.filter(|&(_, end)| at + end < m.duration_ms) {
            m.opening = Some(Opening::Pickup { lift_db, end_ms: at + end_ms });
            return;
        }
    }
    let Some(first) = head.db(start, 5) else { return };
    let rise = first + m.in_gain_db - last;
    if !(-52.0..=-27.0).contains(&last) || rise < 8.0 || m.in_fade_end_ms - at > 4500 {
        return;
    }
    let bass = bass_share(m, b);
    let baseline = opening_rise(m, head, tail, bass);
    if baseline < 4.5 {
        return;
    }
    // If the original attack already cleared the first word, keep
    // it. A bounded trim can ease a loud entrance without fading
    // across the syllable. Retain any later ride the song needs.
    let first_word = b.vocal_start_ms as f64 - m.in_start_ms as f64;
    if b.vocal_end_ms > 0 && first_word >= m.in_song_ms(m.in_fade_end_ms as f64)
        && first_word < m.in_song_ms((at + 4400).min(m.duration_ms) as f64) {
        let start_ms = at + 900;
        let end_ms = (start_ms + 3000).min(m.duration_ms);
        if m.fader_ride.is_none() && end_ms > start_ms + 1000 {
            let depth = (rise - 6.0).clamp(0.0, 10.0).min((end_ms - start_ms) as f32 * 0.004);
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms, end_ms }, db: -depth });
            if opening_rise(m, head, tail, bass) > baseline * 0.8 {
                m.fader_ride = None;
            }
        }
        return;
    }
    // Require a material improvement over the existing plan. Try the
    // shorter fades first so the first line gets as much space as possible.
    let mut best = baseline * 0.8;
    let original = (m.opening, m.in_fade_end_ms, m.fader_ride);
    let mut choice = original;
    for span in [2400, 3400, 4400, 5400] {
        let end = (at + span).min(m.duration_ms);
        if end - at < 1400 || end < original.1 || (span > 4400 && sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end as f64))) {
            continue;
        }
        m.in_fade_end_ms = end;
        // Don't release two cuts across the same downbeat.
        m.fader_ride = original.2.filter(|g| g.outgoing || g.window.start_ms >= end || g.window.end_ms > end + 1400);
        // A quiet start can swell rapidly before the voice enters.
        // Permit a deeper initial cut only on an instrumental opening.
        let vocal = sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end as f64));
        for attack in [3.0, 6.0, 0.0, -6.0, -12.0] {
            if vocal && attack < 0.0 {
                break;
            }
            m.opening = Some(Opening::Ramp { from_db: -(rise - attack).clamp(6.0, 40.0) });
            let score = opening_rise(m, head, tail, bass);
            if score < best {
                best = score * 0.94;
                choice = (m.opening, end, m.fader_ride);
            }
        }
        if best < 4.0 {
            break;
        }
    }
    (m.opening, m.in_fade_end_ms, m.fader_ride) = choice;
}

/// A brief rest can straddle the handoff even if the two-second
/// average looks healthy. Wait for a sustained return in the new
/// recording. A real stop with no answer keeps its original decay.
pub(super) fn ring_through_rest(m: &mut TransitionPlan, b: &TrackAnalysis, head: &Levels) {
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let Some(body) = head.db(end - 1000, 5) else { return };
    let body = body.max(head.db(end - 1800, 5).unwrap_or(body));
    if body < -35.0 {
        return;
    }
    let depth = if m.kind == TransitionKind::ReverbWash && body < -26.0 { 5.0 } else { 7.0 };
    for dt in (-800..=800).step_by(STEP as usize) {
        let Some(rest) = head.db(end + dt, 3) else { return };
        if rest > body - depth {
            continue;
        }
        for back in ((dt + 600).max(200)..=ROOM_TAIL_MS - 400).step_by(STEP as usize) {
            let Some(answer) = head.db(end + back, 4) else { return };
            if answer < body - 5.0 || answer < rest + 7.0 {
                continue;
            }
            if end + back + 400 < b.duration_ms {
                m.room_tail_ms = back + 400;
                if let Some(r) = m.reverb.as_mut() {
                    r.landing_db = r.landing_db.map(|db| db.max(body.min(answer)));
                }
            }
            return;
        }
    }
}
