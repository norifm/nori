use super::entry::bass_fraction;
use super::rests::preroll;
use super::super as plan;
use super::{Levels, STEP};
use crate::automix::mixer::{fader_gains, SWAP_HEARD};
use crate::automix::plan::{Room, sings_after, sings_before, vocal_release};
use crate::types::{Part, TrackAnalysis, TransitionKind, TransitionPlan};

/// The title changes once. Pick the split that puts the most of each
/// deck's audible lead on its own side, not the first isolated hit.
/// Both faders can be fully open for bars while only one song leads.
pub(in super::super) fn takeover(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let mut at = m.in_heard_ms();
    let end = m.out_heard_until_ms().round() as i64;
    if end - at < 5 * STEP {
        return None;
    }
    // The recordings are leveled either by ReplayGain or by the mixer.
    // Model that difference once, whichever path applies the gain.
    let gains = fader_gains(m, m.out_gain_db, plan::loudness_gap(a, b));
    let (mut best, mut peak, mut sum, mut evidence) = (at, 0.0, 0.0, 0.0);
    while at < end {
        let next = (at + STEP).min(end);
        let ms = (at + next) / 2;
        let t = ms as f64;
        let (x, y) = gains(t);
        let mut out = x * x * tail.power(m.out_start_ms + m.out_heard_ms(t) as i64)?;
        let entry = m.in_start_ms + m.in_sample_ms(t) as i64;
        let mut inc = y * y * head.power(entry)?;
        // A held band leaves the rest of the deck audible. Estimate up
        // to 6 dB of attenuation, following the swap and duck releases.
        let held = |amount: f64| (1.0 - 0.5 * amount).powi(2);
        let mut low_cut = 0.0;
        if let Some(s) = m.bass_swap {
            let swapped = ((ms - s.at_ms) as f64 / s.len_ms.max(1) as f64).clamp(0.0, 1.0);
            out *= held(swapped * (y / SWAP_HEARD).min(1.0));
            low_cut = (1.0 - swapped) * (x / SWAP_HEARD).min(1.0);
        }
        if m.held_back.is_some_and(|d| d.part == Part::Drums && ms < d.at_ms) {
            inc *= held(low_cut) * held(1.0);
        } else {
            // The new bass can already lead while the vocal band is still
            // down. The duck doesn't touch the lows.
            let bass = bass_fraction(b, entry).unwrap_or(0.5);
            let duck = m.vocal_duck.map_or(0.0, |d| ((d.until_ms - ms) as f64 / d.release_ms.max(1) as f64).clamp(0.0, 1.0));
            inc *= bass * (1.0 - low_cut).powi(2) + (1.0 - bass) * held(duck);
        }
        // Relative power limits a loud hit to one vote. Quiet gaps
        // carry little weight, and missing measurements use the faders.
        let lead = (out - inc) / (out + inc + 1e-4) * (next - at) as f64;
        evidence += lead.abs();
        sum += lead;
        if sum > peak {
            (best, peak) = (next, sum);
        }
        at = next;
    }
    (evidence > 1.5 * STEP as f64).then_some(best)
}

/// How far the band comes up out of a quiet pickup at a section
/// marker. Require two seconds of music after it so an isolated
/// accent doesn't cause the outgoing deck to close early.
pub(in super::super) fn pickup_rise(b: &TrackAnalysis, music: i64, at: i64) -> Option<f32> {
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let before = head.db(music, 5)?.max(head.db(at - 2400, 10)?);
    let after = head.db(at, 5)?.min(head.db(at + 1000, 5)?);
    Some(after - before)
}

/// Time from the incoming cue to a sustained entrance after a quiet pickup.
fn pickup_attack(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let exit = m.out_start_ms + m.out_fade_start_ms;
    let start = m.in_start_ms;
    let (last, quiet) = (tail.db(exit - 2000, 9)?, head.db(start, 8)?);
    if quiet + m.in_gain_db > last - 8.0 {
        return None;
    }
    // Ignore a lone hit and a rise from silence to tape noise.
    (2400..=10_000).step_by(STEP as usize).find(|&dt| {
        let t = start + dt;
        head.db(t, 1).is_some_and(|db| db >= quiet + 8.0 && db >= b.lufs - 12.0)
            && pickup_rise(b, start, t).is_some_and(|db| db >= 8.0)
    })
}

/// If the band would arrive after the other deck has gone, start its
/// instrumental pickup earlier so the first hit finds the filters open.
pub(in super::super) fn lead_melt(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let Some(at) = pickup_attack(m, a, b) else { return };
    if at <= m.out_fade_end_ms {
        return;
    }
    let lead = (at - m.in_fade_end_ms).min(room.max_len - m.duration_ms).min(m.out_start_ms - a.silence_start_ms);
    // The jump in level can be the first syllable itself.
    let end = m.in_start_ms + m.duration_ms + lead;
    if lead <= 0 || end > room.in_dur || sings_before(b, end as f64) {
        return;
    }
    preroll(m, lead);
    m.in_delay_ms = 0;
    m.in_fade_start_ms = 0;
    if let Some(hp) = &mut m.in_high_pass {
        hp.start_ms = 0;
    }
}

/// A stop or a wash can run out of sound long before a quiet intro builds.
/// Start the pickup under the last phrase, leaving the first strong entrance
/// just past the exit. Keep the outgoing fade and its reverb on the same hit.
pub(in super::super) fn lead_pickup(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let stop = m.kind == TransitionKind::MixRampFade && m.out_fade_start_ms == 0
        && (m.out_start_ms == a.stop_ms || m.out_start_ms == a.exit_ms) && m.bass_swap.is_none();
    if !stop && m.kind != TransitionKind::ReverbWash {
        return;
    }
    let Some(at) = pickup_attack(m, a, b) else { return };
    let exit = m.out_start_ms + m.out_fade_start_ms;
    let start = m.in_start_ms;
    // The last measured vowel can be the start of a held word. Give
    // the outgoing line the same margin it gets on a plain fade.
    let mut lead = at - 600;
    if b.vocal_end_ms > 0 {
        lead = lead.min(b.vocal_start_ms - start - (vocal_release(a) - exit).max(0) - 600);
    }
    // The incoming fade will finish at the exit. Once the other deck
    // and its reverb are gone, that part of the mix can be spent up front.
    let keep = m.reverb.map_or(m.duration_ms, |r| plan::moves::ring_end(r).max(m.out_fade_end_ms).min(m.duration_ms));
    let spare = (room.max_len - keep).min(m.out_start_ms - a.silence_start_ms).max(0);
    lead = lead.min(m.out_fade_start_ms + spare);
    if lead < 1200 || lead <= m.out_fade_start_ms - m.in_delay_ms || m.duration_ms - m.out_fade_start_ms + lead > room.in_dur - start {
        return;
    }
    if lead > m.out_fade_start_ms {
        preroll(m, lead - m.out_fade_start_ms);
        m.duration_ms = m.duration_ms.min(room.max_len);
    }
    m.in_delay_ms = m.out_fade_start_ms - lead;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = m.out_fade_start_ms;
    m.reason += ", quiet pickup under the last phrase";
}

/// Pitch tracking can end on the attack of the final sung note. If
/// it rose from a quiet accompaniment, wait for the level to fall
/// again before letting the next singer in. A steady beat or a single
/// transient is not enough evidence to move the handoff.
pub(in super::super) fn held_note(a: &TrackAnalysis) -> Option<i64> {
    let at = a.vocal_end_ms;
    if at <= 0 || !a.vocals.is_empty() {
        return None;
    }
    let tail = Levels::outro(a)?;
    let bed = tail.db(at - 1400, 5)?;
    let note = tail.db(at - STEP, 2)?;
    if note < bed + 7.0 || tail.db(at + STEP, 2)? < bed + 5.0 {
        return None;
    }
    (600..=1800).step_by(STEP as usize).map(|t| at + t).find(|&t| {
        t < a.silence_end_ms && tail.db(t, 2).is_some_and(|db| db <= bed + 3.0)
    })
}

/// Don't repeat an empty beat at the end of a steep fade.
pub(in super::super) fn faded_beat(a: &TrackAnalysis, at: i64) -> bool {
    let Some(tail) = Levels::outro(a) else { return false };
    let Some(beat) = tail.db(at, 2) else { return false };
    beat < -24.0 && tail.db(at - 1400, 5).is_some_and(|db| db > beat + 10.0)
}

/// A short lock at the end of a long fade may have no audible beat
/// left to trade. Give a much louder entrance a longer blend instead.
pub(in super::super) fn spent_lock(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    if m.duration_ms >= 4500 || m.in_loop.is_some() || m.out_loop.is_some() {
        return false;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return false };
    let head = Levels { start: 0, data: &edge.levels };
    let at = m.out_start_ms;
    tail.db(at - 1000, 5).is_some_and(|db| db < -38.0
        && tail.db(at, 5).is_some_and(|next| next < db - 3.0)
        && head.db(m.in_start_ms, 5).is_some_and(|first| first > db + 22.0))
}

/// A solo tempo glide should still have a band to land on.
pub(in super::super) fn fades_away(a: &TrackAnalysis, start: i64, end: i64) -> bool {
    let Some(tail) = Levels::outro(a) else { return false };
    tail.db(start, 5).zip(tail.db(end - 1000, 5)).is_some_and(|(x, y)| x - y > 9.0)
}

/// A beatless opening can land between two widely spaced notes. Start
/// on the previous note so the room has a chord to carry through the rest.
pub(in super::super) fn last_note(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, music: i64) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let quiet = tail.db(at, 3)?.max(head.db(music, 3)?);
    let note = (1..=12).map(|i| at - STEP * i)
        .find(|&t| tail.db(t, 2).is_some_and(|db| db > quiet + 12.0))?;
    let start = note - 2 * STEP;
    (start >= a.silence_start_ms && !sings_after(a, start as f64)).then_some(start)
}

/// A short wash that starts in the dying resonance can miss the chord
/// entirely. Catch it before the drop, keeping the stop on the same beat.
pub(in super::super) fn stop_preroll(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, entry: i64) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let quiet = tail.db(at - 1000, 5)?;
    let faded = tail.db(at - 2000, 5)? >= quiet + 9.0 && tail.db(at, 2)? <= quiet + 6.0;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let early = head.db(entry, 6)?;
    let lead = if faded && early > quiet + 4.0 {
        2400
    } else if early < quiet - 11.0 && !sings_before(b, (entry + 2400) as f64) {
        1200
    } else {
        return None;
    };
    (at - lead >= a.silence_start_ms).then_some(lead)
}
