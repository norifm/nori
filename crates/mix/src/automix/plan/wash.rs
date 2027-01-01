//! Time a reverb wash to the recorded release of the outgoing phrase.

use super::{Ending, MAX_SKIP_MS, Room, bar_beats, bridge::Levels, moves};
use crate::automix::mixer::LIFT_RELEASE_MS;
use crate::types::{BandMove, DeckEq, Edge, TrackAnalysis, TransitionKind, TransitionPlan, Window};

const STEP: i64 = Edge::LEVEL_MS;

/// Decide where a quiet wash can release the last phrase.
pub(super) fn finish(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let r = m.reverb?;
    let cut = m.out_fade_end_ms;
    let beat = (cut - m.out_fade_start_ms + 1) / 2;
    if m.kind != TransitionKind::ReverbWash || r.send.end_ms != cut || r.fill_break || r.freeze_ms != 0
        || m.bass_swap.is_some() || m.out_eq.is_some() || m.out_tail.is_some() || m.opening.is_some()
        || m.low_pass.is_some() || m.high_pass.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some()
        || m.tempo_ratio != 1.0 || !(300..=900).contains(&beat)
        || m.fader_ride.is_some_and(|f| f.outgoing || f.approach.is_some())
        || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return None; }
    finish_line(m, a, b, room, beat)
        .or_else(|| answer_stop(m, a, b, room, beat))
        .or_else(|| first_breath(m, a, b, room, beat))
}

/// Bring the breath of a quiet first line in under the old beat.
/// The singer takes the middle of the two-beat fade. Reserve the
/// whole fade for the old song if it still has a voice or solo.
fn first_breath(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) -> Option<TransitionPlan> {
    let mut ride = m.fader_ride?;
    let cue = m.in_start_ms;
    let breath = b.vocal_start_ms - cue;
    let end = m.out_start_ms + m.out_fade_end_ms;
    if !(2 * STEP..=1_200).contains(&breath) || b.vocal_end_ms <= b.vocal_start_ms
        || m.echo.is_some() || m.brake.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || m.in_loop.is_some() || m.out_loop.is_some()
        || !m.in_rates.is_empty() || !m.out_rates.is_empty() || m.held_back.is_some() || m.in_eq.is_some()
        || !(0.0..=3.0).contains(&ride.db) || super::sings_after(a, (end - 2 * beat) as f64) { return None; }

    let tail = a.tail.as_ref()?;
    let last = Levels::outro(a)?.db(end - 5 * STEP, 5)?;
    if last < a.lufs - 5.0 || (end - 2 * beat..end).step_by(STEP as usize).any(|t| {
        moves::sings_over(a, Some(tail), true, t as f64, moves::LEAD_UNDER_DB) != Some(false)
    }) { return None; }
    if a.stop_ms > end && !moves::drums_on(a, (end - 2 * beat) as f64, end as f64) {
        let i = (end - (a.duration_ms - tail.levels.len() as i64 * STEP).max(0)) / STEP;
        let bass = tail.part(super::ear::BASS).get(usize::try_from(i - 5).ok()?..i as usize)?;
        if bass.iter().all(|&x| -0.5 * f32::from(x) < a.lufs - moves::LEAD_UNDER_DB) { return None; }
    }

    let head = Levels::intro(b)?;
    let first = moves::lead_from(b, cue)?;
    if first.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64 || head.db(cue, 2)? > b.lufs - 12.0
        || head.db(b.vocal_start_ms, 5)? > b.lufs - 6.0
        || !moves::no_drums(b, cue as f64, (b.vocal_start_ms + beat) as f64) { return None; }

    // If the whole rhythm section keeps going to a measured stop,
    // take the final hit instead of fading in the middle of its run.
    // Backing vocals are fine under the band, a returning lead isn't.
    let cut = m.out_fade_end_ms;
    let mut next = m.clone();
    let mut at = cut - beat;
    if let Some(i) = confirmed_stop(a, end, room, beat) {
        let start = usize::try_from((end - (a.duration_ms - tail.levels.len() as i64 * STEP).max(0)).div_euclid(STEP)).ok()?;
        let voice = tail.part(super::ear::VOICE);
        let full = (start..i).all(|j| {
            let level = tail.levels[j];
            -0.5 * f32::from(level) >= a.lufs - 8.0 && voice[j] >= level.saturating_add(16)
        });
        if full && moves::drums_on(a, (a.stop_ms - 2 * beat) as f64, a.stop_ms as f64)
            && a.vocals.last().is_none_or(|x| x.end_ms <= end) {
            let mut r = m.reverb?;
            sustain(&mut r, b);
            r.wet_db = -4.5;
            let len = m.duration_ms.max(moves::ring_end(r));
            if len > room.max_len { return None; }
            next.lengthen(len);
            next.reverb = Some(r);
            next.out_start_ms = a.stop_ms - cut;
            next.out_fade_start_ms = cut - 3 * beat / 2;
            let ease = |beats: i64, db| Some(BandMove { window: Window { start_ms: (cut - beats * beat).max(0), end_ms: cut }, db });
            next.out_eq = Some(DeckEq { low: ease(3, -8.0), mid: None, high: ease(4, -7.0) });
            at = cut - (2 * beat + 2) / 5;
        }
    }
    let delay = at - breath;
    if delay < 0 || m.in_delay_ms <= delay + STEP || cue + next.duration_ms - delay > room.in_dur { return None; }

    // Stop lifting on the same recorded note. The extra support is
    // limited by the loudest part of the phrase during the release.
    ride.window.end_ms -= m.in_delay_ms - delay;
    let span = ride.window.end_ms - ride.window.start_ms;
    if span < 1_800 { return None; }
    let mut db = (ride.db + 1.5).min(span as f32 / 1_800.0);
    for t in (at..ride.window.end_ms).step_by(STEP as usize) {
        let held = ((ride.window.end_ms - t) as f32 / span as f32).min(1.0);
        db = db.min((b.lufs - head.db(cue + t - delay, 3)?) / held);
    }
    ride.db = ride.db.max(db);
    next.in_delay_ms = delay;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = at;
    next.fader_ride = Some(ride);
    next.reason.push_str(", the first breath over the last beat");
    Some(next)
}

/// A bar chosen for a quiet wash can run through the last syllable.
/// Check the recorded voice here. The lyric clock can end at the
/// start of a long note, or include the silence after it.
fn finish_line(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) -> Option<TransitionPlan> {
    let mut r = m.reverb?;
    let cut = m.out_fade_end_ms;
    let voice = a.tail.as_ref()?.part(super::ear::VOICE);
    let from = (a.duration_ms - voice.len() as i64 * STEP).max(0) - m.out_start_ms;
    let first = (cut - from + STEP / 2).div_euclid(STEP) - 2;
    let line = voice.get(usize::try_from(first).ok()?..)?;
    let sung = |v: &u8| -0.5 * f32::from(*v) >= a.lufs - 12.0;
    let last = line.iter().rposition(sung)?;
    if last > 10 || line.get(..4)?.iter().filter(|v| sung(v)).count() < 3
        || line.get(2..7)?.iter().filter(|v| sung(v)).count() < 2 { return None; }
    let release = from + (first + last as i64 + 1) * STEP + STEP / 2;
    let end = release + beat;
    if m.out_start_ms + end > room.out_dur || (a.stop_ms > 0 && m.out_start_ms + release > a.stop_ms + STEP) { return None; }

    // Bring up the next phrase under the held note, leaving its
    // midrange clear. Let the room die away before a new singer.
    let cue = m.in_start_ms;
    let head = Levels::intro(b)?;
    let mut rise = (-cue).rem_euclid(STEP);
    while rise * 4 < m.duration_ms * 5 && head.db(cue + rise, 5)? < b.lufs - 9.0 { rise += STEP; }
    rise += 5 * STEP / 2;
    if rise < 2 * beat { return None; }
    let delay = (end - beat / 2 - rise).max(0);
    r.send = Window { start_ms: (end - 5 * beat).max(0), end_ms: release };
    r.decay_s = 7.0;
    r.low_cut_hz = 250.0;
    r.wet_db = -4.0;
    // A very sparse intro can leave the held note without a reply.
    // Sustain it only when the first two seconds need that space.
    if head.db(cue + release - delay, 10)? < b.lufs - 18.0 {
        r.freeze_ms = 1_200;
        r.wet_db = -6.0;
    }
    let length = moves::ring_end(r).max(m.duration_ms);
    let through = cue + length - delay;
    if length > room.max_len || delay + 2 * beat > m.duration_ms || through > room.in_dur || super::sings_before(b, through as f64)
        || moves::lead_from(b, cue).is_some_and(|t| t < through) { return None; }
    let mut next = m.clone();
    next.lengthen(length);
    next.reverb = Some(r);
    next.out_fade_start_ms = release;
    next.out_fade_end_ms = end;
    next.out_eq = Some(DeckEq {
        low: Some(BandMove { window: r.send, db: -14.0 }),
        mid: None,
        high: Some(BandMove { window: Window { start_ms: (end - 4 * beat).max(0), end_ms: end }, db: -9.0 }),
    });
    next.in_delay_ms = delay;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = (delay + (rise * 4 / 5).max(2 * beat).min(rise - 30)).min(m.duration_ms);
    // The band's return moves with the pickup. Don't keep a boost
    // meant for the quiet intro over the louder phrase that follows.
    if let Some(ride) = &mut next.fader_ride {
        let sooner = (m.in_delay_ms - delay).max(0);
        ride.window.end_ms -= sooner;
        ride.window.start_ms = (ride.window.start_ms - sooner).max(0);
        if ride.window.end_ms <= ride.window.start_ms { return None; }
    }
    next.reason.push_str(", letting the last word ring out");
    Some(next)
}

/// A guitar or mallet can be several seconds into a quiet intro before
/// the first clear accent. Keep the pickup. A single loud block with
/// nothing under it would only move the hole to the other side.
fn opening_accent(b: &TrackAnalysis, cue: i64) -> Option<(i64, bool)> {
    let head = Levels::intro(b)?;
    let start = cue + (-cue).rem_euclid(STEP) + 4 * STEP;
    for at in (start..cue + 6_000).step_by(STEP as usize) {
        let attack = head.db(at, 1)?;
        if attack < b.lufs - 15.0 || attack < head.db(at - 3 * STEP, 3)? + 5.0 || attack < head.db(at - STEP, 1)? + 3.0 {
            continue;
        }
        let support = head.db(at, 5)? - b.lufs;
        if support < -18.0 { continue; }
        let center = at + STEP / 2;
        let hit = b.intro_beats.iter().filter(|x| x.sure && x.at_ms.abs_diff(center) <= STEP as u64)
            .min_by_key(|x| x.at_ms.abs_diff(center)).map_or(center, |x| x.at_ms);
        return Some((hit, support < -15.0));
    }
    None
}

/// Index of the first block spanning a nearby stop. A single dip
/// followed by a pickup doesn't count as the end of the phrase.
fn confirmed_stop(a: &TrackAnalysis, end: i64, room: Room, beat: i64) -> Option<usize> {
    let stop = a.stop_ms;
    if !(beat..=12 * beat).contains(&(stop - end)) || stop > room.out_dur || stop > a.duration_ms { return None; }
    let tail = a.tail.as_ref()?;
    let voice = tail.part(super::ear::VOICE);
    let from = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    let i = usize::try_from((stop - from).div_euclid(STEP)).ok()?;
    let through = from + i as i64 * STEP;
    let levels = Levels::outro(a)?;
    let last = levels.db(through - 5 * STEP, 5)?;
    if last < a.lufs - 6.0 || voice.len() != tail.levels.len() || i < 5
        || voice.iter().skip(i + 2).any(|&v| -0.5 * f32::from(v) >= a.lufs - moves::LEAD_UNDER_DB) { return None; }
    let rest = (tail.levels.len().saturating_sub(i + 1)).min(5);
    if rest >= 2 && levels.db(through + STEP, rest as i64)? > last - 8.0 { return None; }
    Some(i)
}

/// Hold just one incoming pulse, then let the room decay normally.
fn sustain(r: &mut crate::types::Reverb, b: &TrackAnalysis) {
    r.freeze_ms = (super::bar_ms(b) / bar_beats(b) as f64).round().clamp(300.0, 900.0) as i64;
    r.wet_db = -5.0;
    r.low_cut_hz = 330.0;
    r.decay_s = 6.0;
}

/// A two-beat wash can leave the new song almost silent while the
/// old band was still playing. Line up the first sustained accent
/// with the release, leaving the middle free for the last word.
fn answer_stop(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) -> Option<TransitionPlan> {
    let mut ride = m.fader_ride?;
    let mut r = m.reverb?;
    let stop = a.stop_ms;
    let cue = m.in_start_ms;
    if a.vocal_end_ms > stop + STEP || super::sings_before(b, (cue + 6_000) as f64)
        || !(1.0..=5.0).contains(&ride.db) || m.in_loop.is_some() || m.out_loop.is_some()
        || m.echo.is_some() || m.bend.is_some() || m.in_eq.is_some() || m.held_back.is_some()
        || !m.in_rates.is_empty() || !m.out_rates.is_empty() || m.out_glide.is_some() || m.brake.is_some() { return None; }

    let i = confirmed_stop(a, m.out_start_ms + m.out_fade_end_ms, room, beat)?;
    let voice = a.tail.as_ref()?.part(super::ear::VOICE);
    let (hit, quiet) = opening_accent(b, cue)?;
    let lead = hit - cue;
    if !moves::no_drums(b, cue as f64, hit as f64) { return None; }
    let singing = voice.get(i - 5..i)?.iter().filter(|&&v| -0.5 * f32::from(v) >= a.lufs - moves::LEAD_UNDER_DB).count() >= 2;
    let keep_bar = !quiet && !singing && a.vocal_end_ms <= m.out_start_ms + m.out_fade_start_ms;
    let exit = if keep_bar { m.out_start_ms + m.out_fade_start_ms } else { stop };
    let start = m.out_start_ms.min(exit - lead);
    let at = exit - start;
    let delay = at - lead;
    if start < a.silence_start_ms.max(0) || at < beat { return None; }
    r.send = Window { start_ms: (at - 4 * beat).max(0), end_ms: at };
    r.decay_s = 3.5;
    r.low_cut_hz = 250.0;
    if quiet {
        sustain(&mut r, b);
    } else if keep_bar {
        r.wet_db = -5.0;
        r.decay_s = 5.0;
    }
    let len = m.duration_ms.max(moves::ring_end(r));
    let end = (at + beat).min(room.out_dur - start);
    let until = cue + len - delay;
    if Ending::of(a, room.out_dur).skipped((start + end) as f64) > MAX_SKIP_MS as f64 { return None; }
    if end <= at || len > room.max_len || until > room.in_dur || super::sings_before(b, until as f64)
        || moves::lead_from(b, cue).is_some_and(|t| t < until) { return None; }

    // Return the existing lift by the same note, even if the new
    // fade starts earlier. Allow at least 1.8 s per dB of release.
    let release = (ride.window.end_ms - m.in_delay_ms + delay).min(len + LIFT_RELEASE_MS);
    ride.db = ride.db.min((release - at) as f32 / 1800.0);
    if ride.db < 1.0 { return None; }
    ride.window = Window { start_ms: (release - (ride.db * 1800.0) as i64).min(at + 2000).min(len), end_ms: release };
    let mut next = m.clone();
    next.lengthen(len);
    next.out_start_ms = start;
    next.in_delay_ms = delay;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = delay + (lead - beat.min(lead / 4)).min(4 * beat);
    next.out_fade_start_ms = if keep_bar { at - beat } else { at };
    next.out_fade_end_ms = end;
    next.out_eq = Some(DeckEq {
        low: Some(BandMove { window: r.send, db: if keep_bar { -11.0 } else { -9.0 } }),
        mid: None,
        high: Some(BandMove { window: Window { start_ms: (at - 3 * beat).max(0), end_ms: at }, db: -6.0 }),
    });
    next.reverb = Some(r);
    next.fader_ride = Some(ride);
    next.reason.push_str(", the first accent answering the ending");
    Some(next)
}
