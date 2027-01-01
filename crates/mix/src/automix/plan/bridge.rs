//! Look inside the bars for a rest spanning the handoff. Only a
//! forecast here. The mixer listens for the actual drop and recovery.

mod balance;
mod bass_intro;
mod bass_swap;
mod coda;
mod entry;
mod lead;
mod recorded_fade;
mod response;
mod rests;
mod run_up;
mod singers;
mod takeover;
mod verse;
mod verse_entry;

pub(super) use balance::{lift, open_once_alone, sag, wait_for_the_next};
pub(super) use bass_intro::{over_bass, quiet_intro};
pub(super) use bass_swap::{swap_once_free, swap_sooner};
pub(super) use coda::{closing_chord, quiet_coda};
pub(super) use lead::{across_stop, blend_before_stop, lift_first_line};
pub(super) use recorded_fade::{
    DJ_FADE_MS, fades_from, loud_to, over_quiet_intro, recorded_release, returning_word, rises_at,
};
pub(super) use response::{finish_response, late_band, leaves_playing, measured_from, plays_on};
pub(super) use run_up::{come_under, present, rises_db};
pub(super) use singers::{
    after_fade, after_refrain, answer_rest, cuts_refrain, enter_later, hold_singer, keep_voices_apart,
    loses_both_leads, part_singers, separation_cost, together, under_fader, voices_clash,
};
pub(super) use takeover::{
    faded_beat, fades_away, held_note, last_note, lead_melt, lead_pickup, pickup_rise, spent_lock, stop_preroll,
    takeover,
};
pub(super) use verse::opening_line;
pub(super) use verse_entry::{answer, clear_riser, open_verse, trade_last_line};
#[cfg(test)]
pub(super) use bass_intro::bass_cue;
#[cfg(test)]
pub(super) use recorded_fade::{sinks_at, SUNK_DB};
use entry::{ease_entry, ease_rise, has_rest, recovery, settle};
use lead::count_in;
use recorded_fade::follow_recorded_fade;
use rests::{
    catch_answer, catch_last_note, hold_through_pickup, leave_answer_clear, preroll, prime, returning_chord,
    ring_through_rest, shape_opening,
};
use singers::LATER_LEAST_MS;
use crate::automix::mixer::{deck_gains, LONG_BREAK_DECAY_S};
use crate::automix::plan::{Room, sings_after, sings_before};
use crate::types::{
    Edge, FadeCurve, FaderRide, Opening, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window,
};

pub(super) fn protect_pickup(b: &mut TrackAnalysis) {
    lead::protect(b);
}

const STEP: i64 = Edge::LEVEL_MS;

pub(super) struct Levels<'a> {
    start: i64,
    data: &'a [u8],
}

impl<'a> Levels<'a> {
    pub(super) fn intro(b: &'a TrackAnalysis) -> Option<Self> {
        Some(Self::starting(&b.head.as_ref()?.levels))
    }

    pub(super) fn starting(data: &'a [u8]) -> Self {
        Self { start: 0, data }
    }

    pub(super) fn outro(a: &'a TrackAnalysis) -> Option<Self> {
        Some(Self::ending(a, &a.tail.as_ref()?.levels))
    }

    pub(super) fn ending(a: &TrackAnalysis, data: &'a [u8]) -> Self {
        Self { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data }
    }

    pub(super) fn power(&self, ms: i64) -> Option<f64> {
        let i = usize::try_from((ms - self.start).div_euclid(STEP)).ok()?;
        Some(super::edge_power(*self.data.get(i)?))
    }

    pub(super) fn db(&self, ms: i64, blocks: i64) -> Option<f32> {
        let mut sum = 0.0;
        for i in 0..blocks {
            sum += self.power(ms + i * STEP + STEP / 2)?;
        }
        Some((10.0 * (sum / blocks as f64).log10()) as f32)
    }
}

pub(super) struct HitLevels {
    /// Last second of the old song, dB relative to its usual level.
    pub ending: f32,
    /// Before and after the new hit, dB relative to that last second.
    pub pickup: f32,
    pub attack: f32,
}

/// One second on each side keeps a lone kick from standing in for a
/// whole riff. Compare the decks after loudness matching.
pub(super) fn hit_levels(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, hit: i64) -> Option<HitLevels> {
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let last = tail.db(at - 1_000, 5)?;
    let matched = last - super::loudness_gap(a, b);
    Some(HitLevels {
        ending: last - a.lufs,
        pickup: head.db(hit - hit.rem_euclid(STEP) - 1_000, 5)? - matched,
        attack: head.db(hit, 5)? - matched,
    })
}

pub(super) fn support(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if a.outro_bars.is_empty() || b.intro_bars.is_empty() {
        return;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return };
    let head = Levels { start: 0, data: &edge.levels };
    let fixed = m.kind.beat_matched() || m.tempo_ratio != 1.0 || m.in_loop.is_some() || m.out_loop.is_some()
        || m.in_key.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty();
    if !fixed {
        follow_recorded_fade(m, a, b, &tail, &head);
    }
    let primed_lead = !fixed && lead::support(m, a, b, &head, &tail, room);
    if m.duration_ms < 500 {
        return;
    }
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let (Some(before), Some(after)) = (tail.db(m.out_start_ms - 2000, 10), head.db(end, 10)) else { return };
    let short = m.duration_ms < 1000;
    if short && (fixed || !catch_last_note(m, &tail, &head, before, room, a)) {
        return;
    }
    // A stop can be a rest before one last hit. If both recordings
    // go quiet together, start feeding the room before the rest.
    let pickup = matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade)
        && head.db(m.in_start_ms, 5).is_some_and(|db| db < before - 12.0)
        && head.db(m.in_start_ms + 2000, 5).is_some_and(|db| db > before - 12.0);
    if !fixed && m.opening.is_none() {
        hold_through_pickup(m, a, b, &head, before);
        // Keep a spoken count-in out of the last dry phrase. Rap and
        // speech can lack enough sustained pitch to mark a vocal.
        let wait = m.out_fade_end_ms;
        if m.kind == TransitionKind::ReverbWash && m.in_delay_ms == 0 && m.in_fade_start_ms == 0
            && (500..=2000).contains(&wait) && m.duration_ms + wait <= room.max_len
            && m.bass_swap.is_none() && m.vocal_duck.is_none() && m.mid_dip.is_none()
            && a.vocals.is_empty() && b.vocals.is_empty() && before > -30.0
            // A fader can still be open over silence. In that case the
            // count-in fills the rest and the send needs the earlier note.
            && tail.db(m.out_start_ms + wait - 600, 3).is_some_and(|db| db > before - 6.0)
            && sings_before(b, (m.in_start_ms + 1200) as f64) && count_in(&head, m.in_start_ms, before, true).is_some() {
            m.lengthen(m.duration_ms + wait);
            m.in_delay_ms = wait;
            m.in_fade_start_ms = wait;
            m.in_fade_end_ms += wait;
        }
    }
    let caught = !fixed && m.opening.is_none() && catch_answer(m, &tail, a, before, room);
    if caught {
        leave_answer_clear(m, &tail, b, before);
    }
    let primed = short || primed_lead || caught || (!fixed && (m.kind == TransitionKind::FilterRide || pickup) && prime(m, &tail, a, room));
    if !fixed && m.opening.is_none() {
        ease_entry(m, &tail, &head, a, b);
    }
    m.fader_ride = ease_rise(m, &head, &tail, before, b);
    // When both decks are nearly silent at first, keep the fader
    // moving through the entrance of the band.
    if !fixed && before < -30.0 && matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade)
        && m.in_fade_start_ms == m.in_delay_ms && b.vocals.is_empty()
        && (a.vocals.is_empty() || !sings_after(a, m.out_start_ms as f64))
        && head.db(m.in_start_ms, 5).is_some_and(|db| db < -32.0) {
        if let Some(dt) = (1000..=3000).step_by(STEP as usize).find(|&dt| head.db(m.in_start_ms + dt, 3).is_some_and(|db| db > before + 15.0)) {
            m.in_fade_end_ms = m.in_fade_end_ms.max((m.in_delay_ms + 3 * dt + 2000).min(m.duration_ms));
            m.fade_curve = FadeCurve::SineSquared;
        }
    }
    settle(m, &head, &tail, before, b, room, fixed);
    if m.opening.is_none() {
        shape_opening(m, a, b, &tail, &head);
    }
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let after = head.db(end, 10).unwrap_or(after);
    let mut landing = after;
    // An earlier entrance has a different reference level. Use the
    // chord before the revised cue, not the silence it now covers.
    let mut db = if caught {
        tail.db(m.out_start_ms - 2000, 10).unwrap_or(before).min(after)
    } else if primed {
        before
    } else {
        before.min(after)
    };
    if db < crate::automix::loudness::SILENCE_DB as f32 {
        return;
    }
    // A brake and the filters on a build remove power even with both
    // faders open. A short wash has little time to catch a stop.
    let first = head.db(end, 3);
    let stop = first.is_some_and(|x| x < b.lufs - 14.0);
    let following = head.db(end + 400, 4);
    let silent = following.is_some_and(|x| x < -45.0);
    let soft_entry = before - after > 10.0;
    let low = head.db(end - 200, 4).unwrap_or(after);
    let drops = before - low > 10.0 && low < after - 3.0;
    let short_rest = following.is_some_and(|rest| rest < db - 7.0);
    let steep = before - after - m.in_gain_db.max(0.0) > 12.0;
    let shaped = (steep && (m.kind == TransitionKind::FilterRide || m.out_fade_end_ms - m.out_fade_start_ms < 1500))
        || drops || (short_rest && m.reverb.is_some()) || (m.in_high_pass.is_some() && after > before + 7.0)
        || (m.fader_ride.is_some() && (m.in_high_pass.is_some() || after - before > 10.0))
        || m.brake.is_some() || m.highs_in.is_some() || m.echo.is_some()
        || (m.reverb.is_some() && (before > after + 8.0 || m.duration_ms <= 1600));
    if !primed && !stop && !silent && !shaped && !has_rest(m, &tail, &head, db) {
        return;
    }
    // Hold the return into a nearby attack without shifting either cue.
    // Leave tempo locks, loops and deliberate stops alone.
    let closed = m.out_fade_start_ms >= 0 && m.out_fade_end_ms >= m.out_fade_start_ms && m.out_fade_end_ms <= m.duration_ms;
    if !fixed && closed {
        let old = m.duration_ms;
        let limit = room.max_len.min(old + room.in_dur - end);
        let short_tail = old - m.out_fade_end_ms < 1000;
        let pause = m.fader_ride.is_some() && head.db(end + STEP, 2).is_some_and(|rest| rest < db - 3.0 && rest < after - 8.0);
        if stop || silent || pause || head.db(end - 600, 3).is_some_and(|x| x < db - 3.0) {
            // A fresh chord can cover more time than a wash already
            // several seconds into its decay.
            let horizon = if steep && stop { 3400 } else if silent || (stop && short_tail) { 2600 } else { 1800 };
            let target = if pause { after - 6.0 } else { (db - 4.0).max(b.lufs - 12.0) };
            let deep = first.is_some_and(|x| x < db - 8.0);
            if let Some((dt, release)) = recovery(&head, end, target, horizon, deep) {
                // Leave a normal entrance alone if it already recovered.
                let recovered = dt == 0 && !pause && !stop && !silent && before <= after + 6.0;
                if !recovered && old + dt + 400 <= limit {
                    m.lengthen((old + dt + release).min(limit));
                }
            }
        }
        // A held ending can leave only a fraction of a beat for the
        // level change. Give the room time to follow the last note into
        // a soft intro, without releasing into the next rest.
        if m.duration_ms == old && soft_entry {
            let drop = before - after - m.in_gain_db.max(0.0);
            let fall = ((drop - 4.0) * 165.0).min(5600.0) as i64;
            let from = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
            let to = (from + fall).min(limit);
            let next = end + to - old;
            if to >= old + 600 && head.db(next, 5).is_some_and(|x| x >= after - 4.0) {
                let attack = (0..1600).step_by(STEP as usize).find(|&dt| head.db(next + dt, 3).is_some_and(|x| x > after + 8.0));
                m.lengthen(attack.map_or(to, |dt| (to + dt + 600).min(limit)));
            }
        }
        // A single pickup can give a false sense of recovery. Listen
        // through the next rest before letting the last reflection go.
        let at = end + m.duration_ms - old;
        if let (Some(hit), Some(rest)) = (head.db(at - 600, 5), head.db(at + 400, 4)) {
            if hit > rest + 7.0 && rest < db - 4.0 && db > -32.0 {
                if let Some((dt, release)) = recovery(&head, at + 600, db - 3.0, 2400, true) {
                    let to = m.duration_ms + 600 + dt + release;
                    if to <= limit {
                        m.lengthen(to);
                    }
                }
            }
        }
        if m.duration_ms > old {
            // The extra time can expose a downbeat beyond the original mix.
            if m.fader_ride.is_none() && after > before + 6.0 {
                settle(m, &head, &tail, before, b, room, fixed);
            }
            let next = end + m.duration_ms - old;
            landing = after.max(head.db(next, 10).unwrap_or(after));
            if soft_entry {
                landing = landing.min(head.db(next, 4).unwrap_or(landing) + 2.0);
            }
            db = before.min(landing);
        }
    }
    if !fixed && m.kind == TransitionKind::FilterRide && m.fader_ride.is_none() && a.vocals.is_empty() {
        m.fader_ride = returning_chord(m, &tail, before);
    }
    // A very short incoming track or a locked mix can leave too
    // little room to carry the drop with the return alone.
    if (drops || before - after > 8.0) && m.fader_ride.is_none() && closed && m.out_fade_start_ms >= 1800 {
        let end_ms = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
        let left = m.duration_ms - end_ms;
        let drop = before - after.min(low) - left as f32 * 0.005;
        if drop > 7.0 {
            let end_ms = (end_ms - 500).max(1500);
            let start_ms = (end_ms - 2400).max(0);
            let voice = sings_after(a, m.out_start_ms as f64 + m.out_heard_ms(start_ms as f64));
            // The main fade can be holding a timed last line above
            // the next singer. Do not undo that separation here.
            if !voice || a.vocals.is_empty() {
                let db = -(drop - 3.0).min(if voice { 5.5 } else { 9.0 });
                m.fader_ride = Some(FaderRide { approach: None, outgoing: true, window: Window { start_ms, end_ms }, db });
            }
        }
    }
    // Pick the end of the wash before moving the send. An earlier
    // send must not shorten the decay needed to cover a second rest.
    // A cut on the next song can coincide with a sharp final hit.
    // Move its whole envelope with the cue when priming the wash.
    let last_hit = m.fader_ride.is_some_and(|g| !g.outgoing && g.approach.is_some())
        && tail.db(m.out_start_ms - 600, 3).is_some_and(|db| db >= before)
        && tail.db(m.out_start_ms + 600, 4).is_some_and(|db| db < before - 10.0);
    if !primed && !fixed && m.kind == TransitionKind::ReverbWash && (m.fader_ride.is_none() || last_hit) && (6.0..=18.0).contains(&(before - landing))
        && prime(m, &tail, a, room) {
        db = before.min(landing + 6.0);
    }
    // A very fast exit can expose a quiet first beat even though
    // the next one is loud. Keep the return through a longer fade.
    if drops && before - landing <= 18.0 && m.out_fade_end_ms - m.out_fade_start_ms < 1000 {
        let at = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
        if let Some(first) = head.db(at, 5) {
            landing = landing.min(first.max(landing - 6.0));
        }
    }
    // When the band takes several seconds to enter, a short decay
    // runs out of energy even with the return fully open.
    let mut quiet_seconds = 0;
    let sparse = m.kind != TransitionKind::ReverbWash && m.duration_ms >= 5000 && db > -26.0
        && (1000..=m.duration_ms - 1000).step_by(1000).any(|at| {
            let t = at as f64;
            let quiet = head.db(m.in_start_ms + m.in_sample_ms(t) as i64, 5).is_some_and(|v| v < db - 9.0)
                && tail.db(m.out_start_ms + m.out_heard_ms(t) as i64, 5).is_none_or(|v| v < db - 5.0);
            quiet_seconds = if quiet { quiet_seconds + 1 } else { 0 };
            quiet_seconds >= 4
        });
    let r = m.reverb.get_or_insert(Reverb {
        send: Window { start_ms: 0, end_ms: m.duration_ms },
        decay_s: 10.0, wet_db: 0.0, freeze_ms: 0, fill_break: true, low_cut_hz: 250.0, phrase_db: None, landing_db: None,
    });
    r.fill_break = true;
    // Let the pickup carry the mix. Holding the full outgoing chord
    // here can drown a quiet first word for the entire introduction.
    let lead = matches!(m.opening, Some(Opening::Lead { .. }));
    r.phrase_db = Some(if lead { db.min(-11.0) } else { db });
    r.landing_db = Some(landing);
    if m.kind == TransitionKind::ReverbWash {
        // Keep the low mids of the departing chord above the bass swap.
        r.low_cut_hz = r.low_cut_hz.min(180.0);
        // On a sparse intro allow at most 30 dB of decay between the
        // end of the send and the handoff. Busy intros keep a short accent.
        let pickup = if stop || silent || soft_entry { (m.duration_ms - r.send.end_ms) as f32 * 0.002 } else { 0.0 };
        // A quiet instrumental pickup may lead into a loud first word.
        // Keep the accent alive until the music rises under it.
        let mut lead = m.in_delay_ms;
        if head.db(m.in_start_ms, 4).is_some_and(|x| x < db - 12.0) {
            let horizon = (m.duration_ms - lead).clamp(0, 3000);
            let at = (0..horizon).step_by(STEP as usize)
                .find(|&t| head.db(m.in_start_ms + t, 2).is_some_and(|x| x > db - 6.0));
            lead += at.unwrap_or(horizon);
        }
        let decay = lead as f32 * if primed && lead > 2000 { 0.0035 } else { 0.002 };
        r.decay_s = r.decay_s.max(decay.max(pickup).min(10.0));
    } else {
        r.wet_db = 0.0;
        r.decay_s = r.decay_s.max(10.0);
        if sparse {
            r.low_cut_hz = r.low_cut_hz.min(150.0);
            r.decay_s = r.decay_s.max(LONG_BREAK_DECAY_S);
        }
        if pickup && m.out_tail.is_some() && m.in_delay_ms > 0 {
            // A long vocal hold can use up the decay before the
            // pickup starts. Keep the low mids of the fading chord
            // until the swap, with at most three more seconds of decay.
            r.low_cut_hz = r.low_cut_hz.min(180.0);
            r.decay_s = r.decay_s.max((m.in_delay_ms as f32 * 0.001).min(13.0));
        }
        r.send.end_ms = m.duration_ms;
    }
    if let Some(Opening::Lead { window, .. }) = m.opening {
        if window.end_ms - m.in_delay_ms > 5000 {
            r.decay_s = r.decay_s.min(9.0);
            r.wet_db = r.wet_db.min(-5.0);
        }
    }
    ring_through_rest(m, b, &head);
}

/// The earlier bar-level estimate can mistake a soft phrase, a fade
/// or even a delayed entrance for a gap. Check the finished faders on
/// both source clocks. A real hole must be quieter than either side.
pub(super) fn finish_room(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(mut room) = m.reverb else { return };
    if m.kind == TransitionKind::ReverbWash {
        // A planned accent uses only the departing song. Let it decay
        // naturally instead of feeding the new singer back into it.
        room.fill_break = false;
        room.wet_db -= 6.0;
        m.reverb = Some(room);
        m.room_tail_ms = 0;
        return;
    }
    if !room.fill_break {
        return;
    }
    let gap = m.echo.is_none() && m.brake.is_none() && m.opening.is_none()
        && deep_pause(m, a, b).unwrap_or(false);
    if gap {
        room.wet_db = room.wet_db.min(-10.0);
        m.reverb = Some(room);
    } else {
        m.reverb = None;
        m.room_tail_ms = 0;
    }
}

fn deep_pause(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<bool> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let before = tail.db(m.out_start_ms - 1000, 5)?;
    let after = head.db(m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64, 5)?;
    let limit = 10f64.powf((before.min(after) - 14.0).min(-33.0) as f64 / 10.0);
    let gains = deck_gains(m);
    let mut quiet = 0;
    for ms in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let (x, y) = gains(t);
        let out = if x > 0.0 { x * x * tail.power(m.out_start_ms + m.out_heard_ms(t) as i64)? } else { 0.0 };
        let inc = if y > 0.0 { y * y * head.power(m.in_start_ms + m.in_sample_ms(t) as i64)? } else { 0.0 };
        quiet = if out + inc < limit { quiet + STEP } else { 0 };
        if quiet >= 600 {
            return Some(true);
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests;
