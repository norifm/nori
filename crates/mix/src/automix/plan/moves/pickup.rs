//! Across a large tempo gap the phrases can still meet. Four bars at
//! the new tempo fit three or six at the old one. Let the old groove
//! carry the pickup, then give the new kick the downbeat to itself.

use super::*;
use crate::types::{BandMove, HeldBack};

const STEP: i64 = Edge::LEVEL_MS;

/// Timed words sometimes stop before a held vowel. Require a sustained
/// voice through a measured accent and a quiet stretch on the far side.
fn held_note(m: &TransitionPlan, p: &Pair, beat: i64) -> Option<i64> {
    let a = p.a;
    let cut = m.out_start_ms + m.out_fade_end_ms;
    let last = a.exit_ms;
    if p.s.style != MixStyle::Dj || last < cut + 2 * beat || a.stop_ms > 0 || a.gap_ms > 0 || a.vocal_end_ms > last {
        return None;
    }
    let at = attack(&a.outro_beats, last as f64)? as i64;
    if at > p.room.out_dur - 3 * beat { return None; }
    let lead = a.tail.as_ref()?.part(ear::VOICE);
    let voice = |lo, hi| levels(lead, (a.duration_ms - lead.len() as i64 * STEP).max(0), lo as f64, hi as f64);
    if active(voice(cut - beat, at)?, a.lufs - 9.0) < 0.6
        || active(voice(at - beat, at)?, a.lufs - 9.0) == 0.0
        || active(voice(at + beat, at + 3 * beat)?, a.lufs - LEAD_UNDER_DB) > 0.0 {
        return None;
    }
    Some(at)
}

/// When the next song has a long instrumental swell, let it meet
/// the release. Both the low-pass and bass change follow the swell.
pub(super) fn under_note(m: &mut TransitionPlan, p: &Pair, b: &TrackAnalysis, beat: i64) -> Option<()> {
    m.bass_swap?;
    let at = held_note(m, p, beat)?;
    let head = b.head.as_ref()?;
    let rise = head.levels.windows(2).position(|w| w.iter().all(|&x| -0.5 * f32::from(x) >= b.lufs))? as i64 * STEP;
    let hold = rise - m.in_start_ms;
    let len = hold + 7 * beat;
    if hold <= 7 * beat || hold < m.duration_ms || hold > (at - m.out_start_ms) + 2 * beat || at - hold < p.a.silence_start_ms
        || len > p.room.max_len || len + m.in_start_ms > p.room.in_dur || at - hold + len > p.room.out_dur
        || sings_before(b, (rise + 3 * beat) as f64) || !no_drums(b, m.in_start_ms as f64, (rise + 3 * beat) as f64)
        || first_lead(b).is_some_and(|t| t < rise - STEP) {
        return None;
    }
    m.in_low_pass.as_mut()?.end_ms = hold;
    m.out_start_ms = at - hold;
    m.duration_ms = len;
    m.out_fade_start_ms = hold - beat / 4;
    m.out_fade_end_ms = hold + 5 * beat / 2;
    m.in_fade_end_ms = (hold - 7 * beat).max(beat);
    m.bass_swap = Some(BassSwap { at_ms: hold - 2 * beat, len_ms: 3 * beat, cut_hz: BASS_CUT_HZ });
    m.reason = format!("the opening swell under the last note{}", tail(p.why_not));
    Some(())
}


/// A singer who enters straight away can answer the accent a beat later.
pub(super) fn after_note(m: &mut TransitionPlan, p: &Pair, b: &TrackAnalysis, beat: i64) -> Option<()> {
    let at = held_note(m, p, beat)?;
    let pickup = b.vocal_start_ms - m.in_start_ms;
    let hold = m.out_fade_end_ms;
    if !(STEP..=beat).contains(&pickup) || first_lead(b)?.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64
        || at - hold + m.duration_ms > p.room.out_dur {
        return None;
    }
    let room = m.reverb.as_mut()?;
    room.send = Window { start_ms: (hold - 4 * beat).max(0), end_ms: hold + beat / 4 };
    room.decay_s = (5 * beat) as f32 / 1_000.0;
    m.out_start_ms = at - hold;
    m.out_fade_start_ms = hold - beat / 4;
    m.out_fade_end_ms = hold + 5 * beat / 2;
    m.in_delay_ms = hold + beat - pickup;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = hold + beat - STEP / 2;
    m.reason = format!("the new voice a beat after the sustained note{}", tail(p.why_not));
    Some(())
}

/// A live performance can end on one sustained downbeat, well before
/// the audience fades out. Keep that note when a mix would take out
/// the singer early or enter partway through the next verse.
pub(in crate::automix::plan) fn after_last_note(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    let last = a.outro_beats.last()?;
    let at = last.at_ms;
    if s.style != MixStyle::Dj || !s.beat_match || !s.filter_effects || !s.bass_swap
        || a.gap_ms > 0 || a.stop_ms > 0 || a.lufs <= -60.0 || b.lufs <= -60.0
        || !last.sure || !last.downbeat || a.exit_ms <= 0 || a.exit_ms.abs_diff(at) > STEP as u64 {
        return None;
    }
    let beat = (beat_of(a)?.0.round() as i64).clamp(400, 1_000);
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    let sung = |lo: i64, hi: i64| levels(voice, start, (at + lo * beat) as f64, (at + hi * beat) as f64);
    if active(sung(0, 1)?, a.lufs - 7.0) < 0.6 || active(sung(2, 5)?, a.lufs - 12.0) > 0.1
        || drums_on(a, (at + 2 * beat) as f64, (at + 5 * beat) as f64) {
        return None;
    }

    let mut cue = music_start(Some(b), room.in_dur);
    if b.vocal_start_ms > cue && b.vocal_start_ms < cue + 2 * beat {
        cue = b.silence_start_ms.max(0);
    }
    let lead = lead_from(b, cue);
    let timed = (b.vocal_start_ms >= cue && b.vocal_end_ms > 0).then_some(b.vocal_start_ms);
    let first = lead.into_iter().chain(timed).min();
    let cut = old.out_unsung_from_ms.is_some_and(|t| t < at - 2 * beat)
        || old.out_start_ms as f64 + old.out_held_ms() < at as f64;
    let skipped = b.vocal_start_ms > cue && b.vocal_start_ms + 2 * beat < old.in_start_ms
        && lead.is_some_and(|t| t.abs_diff(b.vocal_start_ms) <= (2 * beat) as u64);
    if !cut && !skipped { return None; }

    let hit = if b.intro_end_ms >= cue + 3 * beat { b.intro_end_ms } else { cue + 6 * beat };
    let head = b.head.as_ref()?;
    let levels_in = &head.levels;
    // A soft instrumental introduction can have a second, much
    // stronger downbeat. Carry the last phrase right up to the kick.
    let kick_in = b.intro_bars.iter().enumerate().find(|(_, bar)| kick(bar) && bar.level_db >= -LEAP_UNDER_DB)
        .filter(|(i, bar)| *i >= 6 && bar.low_db > -LEAP_UNDER_DB && bar.start_ms > hit + 4 * beat
            && first.is_none_or(|t| t >= bar.start_ms));
    let line = first.filter(|&t| t <= hit + STEP);
    let entry = if let Some((i, bar)) = kick_in {
        cue = b.intro_bars[i - 6].start_ms.max(cue);
        bar.start_ms
    } else { line.unwrap_or(hit) };

    // A short answer can follow the pause. It needs a quiet lead-in,
    // with enough space before the first full beat or the next voice.
    let answer = sung(5, 11).and_then(|tail| tail.windows(3).rposition(|w| active(w, a.lufs - 12.0) == 1.0));
    let pickup = power(levels(levels_in, 0, (entry - 2 * beat) as f64, (entry - beat) as f64)?);
    let pickup_db = 10.0 * pickup.log10() as f32 - b.lufs;
    let bare = pickup_db < -18.0 && line.is_some();
    if bare { cue = cue.max(entry - 4 * beat); }
    let hand = entry - cue;
    if !(2 * beat..=18 * beat).contains(&hand) { return None; }
    // A loud pickup can carry the extra pause, but its attack needs
    // to clear the last word. Leave room both in time and in the mids.
    let loud = kick_in.is_none() && pickup_db > -LEAP_UNDER_DB;
    let answer = answer.filter(|_| line.is_none() || hand < 6 * beat || loud && hand < 8 * beat);
    let land = if let Some(i) = answer {
        at + 6 * beat + (i as i64 + 3) * STEP + if loud { 4 * beat / 5 } else { 0 }
    } else if line.is_some() && hand < 5 * beat { at + 4 * beat } else { at + 2 * beat };
    let from = land - hand;
    let end = hand + if line.is_some() { 3 * beat } else { 4 * beat };
    let length = end + 3 * beat;
    if from < a.silence_start_ms.max(0) || length > room.max_len || from + length > room.out_dur
        || cue < b.silence_start_ms || cue - b.silence_start_ms > MAX_SKIP_MS || cue + length > room.in_dur
        || Ending::of(a, room.out_dur).skipped((from + end) as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    let level = power(levels(levels_in, 0, (entry - beat) as f64, (entry + beat) as f64)?);
    let db = 10.0 * level.log10() as f32 - b.lufs;
    if db < -11.0 { return None; }
    let mut m = handover(TransitionKind::FilterRide, from as f64, 0.0, cue as f64, length as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.in_fade_end_ms = hand - if kick_in.is_some() { 2 * beat / 5 } else { 3 * beat / 4 };
    m.out_fade_start_ms = hand - beat * 3 / 4;
    m.out_fade_end_ms = end;
    m.bass_swap = Some(BassSwap { at_ms: hand - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    m.low_pass = Some(low_pass(hand - beat, hand + 2 * beat, 1_200.0));
    if kick_in.is_some() || hand > 4 * beat && !no_drums(b, cue as f64, (entry - beat) as f64) {
        m.held_back = Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: hand - 3 * beat / 2, db: -24.0 });
    }
    // In a long pause the next riff can answer the held note before
    // the singer comes back. Check the actual parts under the fade,
    // and stop feeding the reverb before that quiet reply.
    let note = at - from;
    let riff_start = (cue + note) as f64;
    let part = |k| levels(head.part(k), 0, riff_start, riff_start + (6 * beat) as f64);
    if kick_in.is_some() && answer.is_some() && note >= 2 * beat && land - at >= 8 * beat
        && part(ear::DRUMS).is_some_and(|x| active(x, b.lufs - NO_DRUMS_DB) <= NO_DRUMS_SHARE)
        && part(ear::VOICE).is_some_and(|x| active(x, b.lufs - LEAD_UNDER_DB) == 0.0)
        && part(ear::BAND).is_some_and(|x| (-14.0..=-4.0).contains(&(10.0 * power(x).log10() as f32 - b.lufs)))
    {
        let send = Window { start_ms: note - 2 * beat, end_ms: note + beat };
        m.reverb = Some(Reverb { wet_db: -3.5, decay_s: 5.0, freeze_ms: beat / 2, low_cut_hz: 370.0, ..short_room(send) });
        m.in_fade_end_ms = note + 6 * beat;
        if let Some(kit) = &mut m.held_back { kit.at_ms = note + 5 * beat; }
        // Compare the same 600 ms that confirmed the reply. A quiet riff
        // can fill the pause, but one that swells over those words should
        // dip just for the reply and recover on the downbeat.
        let reply_power = |part: &[u8], from, hit: i64| {
            let end = hit - beat;
            levels(part, from, (end - 3 * STEP) as f64, end as f64).map(power)
        };
        let lead = reply_power(voice, start, land)?;
        let riff = reply_power(head.part(ear::BAND), 0, entry)?;
        let margin = 10.0 * (lead / riff).log10() as f32 - m.in_gain_db;
        if margin < 0.0 {
            let approach = Some(Window { start_ms: hand - 5 * beat, end_ms: hand - 2 * beat });
            let window = Window { start_ms: hand - beat / 2, end_ms: hand + beat };
            m.fader_ride = Some(FaderRide { window, outgoing: false, approach, db: (margin - 1.5).max(-5.0) });
        } else {
            let end_ms = hand - 7 * beat / 4;
            let window = Window { start_ms: end_ms - 3 * beat, end_ms };
            m.fader_ride = Some(FaderRide { window, outgoing: false, approach: None, db: 3.0 });
        }
    } else if kick_in.is_some() || bare {
        let window = Window { start_ms: hand - beat / 2, end_ms: hand + 5 * beat };
        m.fader_ride = Some(FaderRide { window, outgoing: false, approach: None, db: -1.5 });
    } else if answer.is_some() && loud {
        let window = Window { start_ms: hand - 3 * beat / 2, end_ms: hand + beat / 3 };
        let band = |db| Some(BandMove { window, db });
        m.in_eq = Some(DeckEq { low: None, mid: band(-9.0), high: band(-6.0) });
    } else if db < -3.0 {
        let window = Window { start_ms: hand - beat, end_ms: hand + beat };
        m.fader_ride = Some(FaderRide { window, outgoing: false, approach: None, db: (-3.0 - db).min(2.5) });
    }
    m.reason = "the new pickup answers the last sustained note".into();
    m.takeover_ms = bridge::takeover(&m, a, b);
    Some(m)
}

/// A second pass through the same vocal sample can lead straight into
/// the drop. The accompaniment alone can repeat under different words.
/// Check both the voice and the midrange through the last bar, where
/// the drums often change. Edge levels are in half decibels.
fn repeated_pickup(b: &TrackAnalysis, entry: usize, head: &Edge) -> bool {
    let bars = &b.intro_bars;
    if entry != 4 || bars.len() <= entry { return false; }
    let (a, c) = (bars[0].start_ms, bars[entry].start_ms);
    if a < 0 || c <= a || b.vocal_start_ms.abs_diff(a) > STEP as u64 || b.vocal_end_ms < 2 * c - a
        || first_lead(b).is_some_and(|t| t + STEP < a)
        || !bars[..3].iter().all(|r| r.repeat4.is_some_and(|v| v >= 0.75))
        || !bars[3].repeat4.is_some_and(|v| v >= 0.65) {
        return false;
    }
    let at = |t: i64| ((t + STEP / 2) / STEP) as usize;
    let n = at(c - a);
    if !(10..=80).contains(&n) { return false; }
    let same = |levels: &[u8], mean: usize, most: u8| {
        let Some(first) = levels.get(at(a)..at(a) + n) else { return false };
        let Some(second) = levels.get(at(c)..at(c) + n) else { return false };
        let (lo, hi) = first.iter().fold((255u8, 0u8), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        let diffs = first.iter().zip(second).map(|(x, y)| x.abs_diff(*y));
        hi - lo >= 12 && diffs.clone().all(|d| d <= most) && diffs.map(usize::from).sum::<usize>() <= n * mean
    };
    same(&head.mids, 2, 6) && same(head.part(ear::VOICE), 5, 16)
}

/// Find four full bars ending on a real bass entrance. A marker on
/// its own can be a new verse with the same drums underneath it.
fn build(b: &TrackAnalysis, beat: f64, head: &Edge) -> Option<i64> {
    let bars = &b.intro_bars;
    let hit = bars.iter().position(|x| x.start_ms.abs_diff(b.drop_ms) as f64 <= 0.2 * beat)?;
    let entry = hit.checked_sub(4)?;
    let cue = bars[entry].start_ms;
    if b.silence_start_ms < 0 || cue < b.silence_start_ms || cue - b.silence_start_ms > MAX_SKIP_MS
        || ((b.drop_ms - cue) as f64 - 16.0 * beat).abs() > 0.15 * beat {
        return None;
    }
    let rise = &bars[entry..hit];
    let drop = bars.get(hit..hit + 2)?;
    let bass = rise.iter().map(|x| x.low_db).sum::<f32>() / 4.0;
    if bass > -6.0 || (drop[0].low_db + drop[1].low_db) / 2.0 < bass + 6.0
        || (drop[0].level_db + drop[1].level_db) / 2.0 < -LEAP_UNDER_DB || !kick(&drop[0]) {
        return None;
    }
    // A kick as strong as the drop is already an entrance, unless
    // the singer has led us in even earlier.
    if kick(&rise[3]) && rise[3].low_db >= drop[0].low_db - 3.0 && !sings_before(b, b.drop_ms as f64 - 4.0 * beat) {
        return None;
    }
    if sings_before(b, cue as f64) {
        if !repeated_pickup(b, entry, head) { return None; }
    } else if first_lead(b).is_some_and(|t| t + STEP < cue) {
        return None;
    }
    Some(cue)
}

fn levels(part: &[u8], start: i64, from: f64, to: f64) -> Option<&[u8]> {
    if from < start as f64 { return None; }
    let at = |t: f64| ((t - start as f64) / STEP as f64).round() as usize;
    part.get(at(from)..at(to)).filter(|x| !x.is_empty())
}

fn active(values: &[u8], floor: f32) -> f64 {
    values.iter().filter(|&&v| -0.5 * f32::from(v) > floor).count() as f64 / values.len() as f64
}

fn power(values: &[u8]) -> f64 {
    values.iter().map(|&x| edge_power(x)).sum::<f64>() / values.len() as f64
}

/// After the kit stops, feedback can stay as loud as the band for
/// several bars. Clear it at the last line, before it covers the pickup.
pub(in crate::automix::plan) fn after_ring(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    let at = a.vocal_end_ms;
    let end = music_end(a, room.out_dur);
    if s.style != MixStyle::Dj || !s.filter_effects || !s.bass_swap || !s.beat_match
        || a.gap_ms > 0 || a.lufs <= -60.0 || b.lufs <= -60.0 || at <= 0
        || end - at < 6_000 || a.outro_beats.last()?.at_ms > at - 2_000
        || a.vocals.last().is_some_and(|x| x.end_ms > at) || drums_on(a, at as f64, end as f64) {
        return None;
    }
    let edge = a.tail.as_ref()?;
    let sustained = |part: &[u8], under| {
        let start = (a.duration_ms - part.len() as i64 * STEP).max(0);
        Some(active(levels(part, start, (at + 3 * STEP) as f64, (end - STEP) as f64)?, a.lufs - under))
    };
    if sustained(&edge.mids, 9.0)? < 0.8 || sustained(edge.part(ear::BASS), 15.0)? > 0.1
        || sustained(edge.part(ear::VOICE), 9.0)? > 0.1 {
        return None;
    }

    // Give a quiet introduction several bars. A call needs the beat
    // just before the release, with its fader up by the first syllable.
    let beat = beat_of(b)?.0.round() as i64;
    let music = music_start(Some(b), room.in_dur);
    let voice = first_lead(b).into_iter().chain((b.vocal_start_ms > 0).then_some(b.vocal_start_ms)).min();
    let long = voice.filter(|&t| t - music >= 8_000 && no_drums(b, music as f64, t as f64));
    let call = voice.filter(|&t| t < music + 2 * beat);
    let head = &b.head.as_ref()?.levels;
    // A loud first bar can stop again. If the band drops out before
    // the downbeat, put the rest under the chord and land on the hit.
    let alone = music + 8 * beat;
    let rest = b.drop_ms > alone + 2 * beat && b.drop_ms - 4 * beat <= b.silence_start_ms + MAX_SKIP_MS
        && voice.is_none_or(|t| t >= b.drop_ms)
        && levels(head, 0, alone as f64, b.drop_ms as f64).is_some_and(|bars| {
            bars.windows((2 * beat / STEP).max(1) as usize).any(|w| 10.0 * power(w).log10() < f64::from(b.lufs - 14.0))
        });
    let (cue, lead, fade, fall) = if rest {
        (b.drop_ms - 4 * beat, 4 * beat, 3 * beat, 5 * beat)
    } else if let Some(t) = long {
        let lead = (24 * beat).min(9_000);
        let cue = music.max(t - lead - (4 * beat).min(1_500));
        (cue, lead, lead * 3 / 4, (5 * beat).min(2_500))
    } else if let Some(t) = call {
        (music, beat, (t - music - STEP).clamp(STEP, beat), 4 * beat)
    } else {
        (music, 4 * beat, 4 * beat, 4 * beat)
    };
    let hand = lead.max(6 * beat);
    let length = hand + 8 * beat;
    if cue - b.silence_start_ms > MAX_SKIP_MS || cue + length > room.in_dur || length > room.max_len
        || at - hand < a.silence_start_ms || at + 8 * beat > room.out_dur || at + fall < end - MAX_SKIP_MS
        || voice.is_some_and(|t| cue > t + STEP) {
        return None;
    }
    let entry = power(levels(head, 0, (cue + lead - beat) as f64, (cue + lead + 2 * beat) as f64)?);
    let level = 10.0 * entry.log10() as f32 - b.lufs;
    if level < -11.0 { return None; }

    let mut m = handover(TransitionKind::FilterRide, (at - hand) as f64, (hand - lead) as f64, cue as f64, length as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = m.in_delay_ms + fade;
    m.out_fade_start_ms = hand - beat;
    m.out_fade_end_ms = hand + fall;
    m.bass_swap = Some(BassSwap { at_ms: hand - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    if rest || long.is_some() || call.is_some() {
        let db = if rest { (-level).clamp(-2.5, 0.0) } else if long.is_some() { (-3.0 - level).clamp(0.0, 3.0) } else { (-3.0 - level).clamp(-2.0, 1.5) };
        let window = Window { start_ms: m.in_fade_end_ms, end_ms: m.in_fade_end_ms + 6 * beat };
        m.fader_ride = (db != 0.0).then_some(FaderRide { window, outgoing: false, approach: None, db });
        m.low_pass = Some(low_pass(hand - 6 * beat, hand + beat, 800.0));
    } else {
        let window = Window { start_ms: hand - 2 * beat, end_ms: hand + beat };
        let band = |db| Some(BandMove { window, db });
        m.out_eq = Some(DeckEq { low: None, mid: band(-8.0), high: band(-6.0) });
        m.high_pass = Some(Sweep { start_ms: hand - 4 * beat, end_ms: hand + beat, from_hz: 24.0, to_hz: 320.0 });
    }
    m.reason = "the new pickup under a ringing ending".into();
    m.takeover_ms = bridge::takeover(&m, a, b);
    Some(m)
}

/// The cue after a spoken tag misses the call and plays only the answer.
/// Keep the instrumental intro when the old kit can carry it to the tag.
pub(super) fn opening_tag(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis, beat: i64) -> Option<TransitionPlan> {
    let a = p.a;
    let [tag, verse, ..] = &b.vocals[..] else { return None };
    let swap = old.bass_swap?;
    let cue = b.silence_start_ms;
    let word = b.vocal_start_ms;
    if !p.s.bass_swap || cue < 0 || cue >= word || word > p.room.in_dur || tag.start_ms != word
        || tag.end_ms.abs_diff(old.in_start_ms) > STEP as u64 || tag.end_ms - word < 2 * beat {
        return None;
    }
    let hand = word - cue;
    let hit = old.out_start_ms + swap.at_ms + swap.len_ms;
    let from = hit - hand;
    let bar = bar_ms(b) as i64;
    let length = hand + ROOM_MS as i64;
    if !(bar..=4 * bar).contains(&hand) || hand < 5 * beat || cue + length > p.room.in_dur
        || !(bar..=3 * bar).contains(&verse.start_ms.saturating_sub(tag.end_ms))
        || a.stop_ms > 0 && a.stop_ms <= hit + beat || sings_after(a, from as f64)
        || !drums_on(a, from as f64, hit as f64) || !drums_on(a, (hit - 2 * beat) as f64, hit as f64)
        || first_lead(b)?.abs_diff(word) > (4 * STEP) as u64 || !no_drums(b, cue as f64, tag.end_ms as f64) {
        return None;
    }
    let band = levels(b.head.as_ref()?.part(ear::BAND), 0, cue as f64, word as f64)?;
    // A final drum fill on its own cannot support a long pickup.
    let bass = a.tail.as_ref()?.part(ear::BASS);
    let start = a.duration_ms - bass.len() as i64 * STEP;
    let last = levels(bass, start, (hit - 2 * beat) as f64, hit as f64)?;
    if active(band, b.lufs - 16.0) < 0.5 || active(last, a.lufs - 18.0) < 0.5 { return None; }
    let mut m = blank(TransitionKind::ReverbWash, from, cue, length, "the opening tag on the last beat".into());
    m.in_fade_end_ms = hand - STEP;
    m.out_fade_start_ms = hand - 3 * beat;
    m.out_fade_end_ms = hand + 3 * beat / 2;
    m.bass_swap = Some(BassSwap { at_ms: hand - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    let send = Window { start_ms: hand - 5 * beat, end_ms: hand + beat / 3 };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 3.8, low_cut_hz: 370.0, ..short_room(send) });
    Some(m)
}

/// A long instrumental ending can thin out before a late drop cue.
/// Run the drumless opening over the last full groove so the voice
/// comes in as the band drops away, ahead of the incoming bass.
pub(super) fn before_break(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis, pulse: f64, next: f64) -> Option<TransitionPlan> {
    let a = p.a;
    let cue = music_start(Some(b), p.room.in_dur);
    let hit = b.intro_end_ms;
    let lead = hit.checked_sub(cue)?;
    if !p.s.bass_swap || a.stop_ms > 0 || a.exit_ms > 0 || cue < 0 || !(1..=MAX_SKIP_MS).contains(&lead)
        || old.in_start_ms < hit + (4.0 * next) as i64
        || b.vocal_start_ms < cue + 2 * lead / 3 || b.vocal_start_ms > hit
        || (lead as f64) < 4.0 * pulse || hit >= p.room.in_dur
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 35) {
        return None;
    }
    let head = b.head.as_ref()?;
    let kit = head.part(ear::DRUMS);
    let voice = head.part(ear::VOICE);
    if active(levels(kit, 0, cue as f64, hit as f64 - STEP as f64)?, b.lufs - NO_DRUMS_DB) > NO_DRUMS_SHARE
        || active(levels(voice, 0, hit as f64, hit as f64 + 4.0 * next)?, b.lufs - LEAD_UNDER_DB) < 0.5 {
        return None;
    }
    let t = |beats: f64| (pulse * beats).round() as i64;
    let end = Ending::of(a, p.room.out_dur);
    let at = a.outro_bars.windows(3).rev().find(|w| {
        w[0].level_db >= -8.0 && w[1..].iter().all(|bar| bar.level_db <= -10.0 && bar.level_db <= w[0].level_db - 6.0)
            && w[1].start_ms + t(4.0) <= old.out_start_ms + old.in_delay_ms
            && end.skipped((w[1].start_ms + t(7.0)) as f64) <= MAX_SKIP_MS as f64
    })?[1].start_ms;
    let start = at - lead;
    if sings_after(a, start as f64) || !drums_on(a, start as f64, at as f64) || cue + lead + t(7.0) > p.room.in_dur {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, start as f64, 0.0, cue as f64, (lead + t(7.0)) as f64);
    m.in_fade_end_ms = 2 * lead / 3;
    m.out_fade_start_ms = lead - t(1.5);
    m.out_fade_end_ms = lead + t(1.5);
    m.out_tail = Some(Tail { db: -10.0, end_ms: m.duration_ms });
    m.high_pass = Some(Sweep { start_ms: lead - t(2.0), end_ms: m.duration_ms, from_hz: 20.0, to_hz: 430.0 });
    m.bass_swap = Some(BassSwap { at_ms: lead - t(0.6), len_ms: t(0.6), cut_hz: BASS_CUT_HZ });
    let release = (8.0 * next).round() as i64;
    let window = Window { start_ms: lead, end_ms: (lead + release).min(m.duration_ms + crate::automix::mixer::SOLO_RELEASE_MS) };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -4.0 });
    m.reason = "first line over the break in the instrumental ending".into();
    Some(m)
}

/// Two quiet sections can line up even with the faders wide open.
/// If the kit and the voice have both fallen away, move the whole
/// pickup so the new drums answer the last accent of the band.
pub(super) fn meet_break(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, pulse: f64) -> Option<TransitionPlan> {
    let end = a.exit_ms;
    let hit = b.drop_ms;
    let lead = old.out_fade_start_ms;
    let wait = old.out_start_ms + lead - end;
    if end <= 0 || hit <= 0 || old.bass_swap.is_none() || old.high_pass.is_none() || old.reverb.is_some()
        || (old.in_start_ms + lead - old.in_delay_ms).abs_diff(hit) > STEP as u64
        || (wait as f64) < 3.0 * pulse || (hit - old.in_start_ms) as f64 <= 2.0 * pulse
        || sings_before(b, (hit + old.out_fade_end_ms - lead) as f64)
        || a.vocals.iter().any(|v| v.end_ms > end) || !no_drums(b, old.in_start_ms as f64, (hit - STEP) as f64) {
        return None;
    }
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let first = a.duration_ms - tail.levels.len() as i64 * STEP;
    let exit = end as f64;
    let before = |x| levels(x, first, exit - 4.0 * pulse, exit);
    let after = |x| levels(x, first, (end + STEP) as f64, (end + wait) as f64);
    let kit = tail.part(ear::DRUMS);
    let drum = head.part(ear::DRUMS);
    if power(before(&tail.levels)?) < 3.0 * power(after(&tail.levels)?)
        || power(before(kit)?) < 4.0 * power(after(kit)?)
        || active(levels(tail.part(ear::VOICE), first, (end + STEP) as f64, a.silence_end_ms as f64)?, a.lufs - LEAD_UNDER_DB) > 0.0
        || active(levels(head.part(ear::VOICE), 0, old.in_start_ms as f64, hit as f64)?, b.lufs - LEAD_UNDER_DB) > 0.0
        || active(levels(drum, 0, hit as f64, hit as f64 + 4.0 * pulse)?, b.lufs - NO_DRUMS_DB) < 0.3 {
        return None;
    }
    // Let the last note resolve for one beat when the recording
    // still marks that beat. Otherwise use the final strike itself.
    let at = attack(&a.outro_beats, exit + pulse).or_else(|| attack(&a.outro_beats, exit))?;
    let start = at.round() as i64 - lead;
    if start < a.silence_start_ms { return None; }
    let mut m = old.clone();
    m.out_start_ms = start;
    // A long riff at full level can cover the final shout or string
    // figure. Release it over the last beat, by the first kick.
    if m.fader_ride.is_none() && lead as f64 > 4.0 * pulse
        && active(levels(head.part(ear::BAND), 0, hit as f64 - 4.0 * pulse, hit as f64)?, b.lufs - LANDS_UNDER_DB) > 0.5
        && (active(before(tail.part(ear::VOICE))?, a.lufs - LANDS_UNDER_DB) > 0.5
            || active(before(tail.part(ear::BAND))?, a.lufs - 2.0) > 0.5) {
        let window = Window { start_ms: lead - pulse.round() as i64, end_ms: lead };
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -4.5 });
    }
    m.reason = "the first kick answers the closing accent".into();
    Some(m)
}

/// A drop can start on the last syllable of a short call. Keep the
/// whole call. Over an instrumental the kick stays on the switch. Over
/// a last line (or a ringing kit) the call itself takes that beat.
pub(super) fn call_before_drop(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64) -> Option<TransitionPlan> {
    let hit = b.drop_ms;
    let call = hit - b.vocal_start_ms;
    if old.kind != TransitionKind::ReverbWash || old.in_fade_end_ms - old.in_delay_ms > STEP
        || old.in_start_ms.abs_diff(hit) > STEP as u64 || !(beat..=3 * beat).contains(&call)
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 35)
        || first_lead(b)?.abs_diff(b.vocal_start_ms) > STEP as u64 {
        return None;
    }
    let lead = (call + beat / 2) / beat * beat;
    let from = hit - lead - beat / 2;
    let bass = b.head.as_ref()?.part(ear::BASS);
    if from < b.silence_start_ms || call.abs_diff(lead) > (beat / 4) as u64
        || active(levels(bass, 0, from as f64, (hit - STEP) as f64)?, b.lufs - LEAD_UNDER_DB) > 0.0 {
        return None;
    }
    let at = old.in_delay_ms + hit - old.in_start_ms;
    let end = old.out_start_ms + at;
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    let last = levels(voice, start, (end - lead - STEP) as f64, end as f64)?;
    let wait = old.reverb.is_some() || active(last, a.lufs - LEAD_UNDER_DB) > 0.0
        || a.vocals.iter().any(|v| v.start_ms < end && v.end_ms > end - lead);
    let delay = at - beat / 2 - if wait { 0 } else { lead };
    if delay < 0 || delay + 5 * beat / 8 > old.duration_ms { return None; }
    let mut m = old.clone();
    m.in_start_ms = from;
    m.in_delay_ms = delay;
    m.in_fade_end_ms = delay + (5 * beat / 8).min(b.vocal_start_ms - from);
    if !wait { m.out_fade_start_ms = m.out_fade_start_ms.min(at - lead); }
    m.reason = if wait { "the full call after the last beat" } else { "the call before the drop over the old groove" }.into();
    Some(m)
}

/// A projected beat or two in a silent tail can turn a switch into a
/// pause. Count from the final drum we actually measured.
pub(super) fn final_strike(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64, next: i64) -> Option<TransitionPlan> {
    if a.exit_ms > 0 || a.stop_ms > 0 || old.kind != TransitionKind::ReverbWash || old.high_pass.is_none()
        || old.reverb.is_some() || old.bass_swap.is_none() || old.in_fade_end_ms - old.in_delay_ms > STEP {
        return None;
    }
    let drum = a.outro_beats.iter().rfind(|x| x.sure)?;
    let last = drum.at_ms;
    let gap = old.out_start_ms + old.in_fade_end_ms - last;
    let cue = old.in_start_ms + old.in_fade_end_ms - old.in_delay_ms;
    if gap.abs() > 4 * beat || !drums_on(a, (last - 4 * beat) as f64, last as f64)
        || drums_on(a, (last + beat) as f64, a.silence_end_ms as f64) {
        return None;
    }
    if drum.downbeat && gap.abs() <= 40 && old.in_start_ms <= b.silence_start_ms + STEP {
        return last_riff(a, b, last, beat, next);
    }
    if gap < beat || cue < 2 * next { return None; }
    let hit = b.intro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms.abs_diff(cue) <= 35)?.at_ms;
    let head = b.head.as_ref()?;
    let tail = a.tail.as_ref()?;
    let start = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    let voice = tail.part(ear::VOICE);
    let lead = |from: i64, to: i64| {
        let span = levels(voice, start, from as f64, to as f64)?;
        Some(active(span, a.lufs - LEAD_UNDER_DB))
    };
    let struck = levels(tail.part(ear::DRUMS), start, (last - STEP / 2) as f64, (last + STEP) as f64)?;
    if 2 * gap >= 3 * beat && b.vocal_start_ms > hit + 4 * next && a.vocal_end_ms <= last + beat / 2
        && active(struck, a.lufs - NO_DRUMS_DB) > 0.0 && lead(last + 2 * beat, a.silence_end_ms)? == 0.0
        && !no_drums(b, hit as f64, (hit + 4 * next) as f64)
        && first_lead(b).is_none_or(|t| t > hit + 2 * next) {
        // A final shout can run past a timed line. Let the next
        // melody wait one beat for it. Percussion alone can overlap.
        let note = levels(voice, start, last as f64, (last + beat) as f64)?;
        let shout = 10.0 * power(note).log10() > f64::from(a.lufs) - 9.0;
        let riff = levels(head.part(ear::BAND), 0, hit as f64, (hit + next) as f64)?;
        let at = if shout && active(riff, b.lufs - LEAD_UNDER_DB) > 0.0 { last + beat } else { last };
        let bar = 4 * beat;
        let mut m = handover(TransitionKind::ReverbWash, (at - bar) as f64, (bar - 50) as f64, (hit - 50) as f64, (bar + 3 * beat) as f64);
        m.in_fade_end_ms = bar;
        m.out_fade_start_ms = bar - beat / 2;
        m.out_fade_end_ms = bar + 5 * beat / 2;
        m.high_pass = Some(Sweep { start_ms: bar, end_ms: m.out_fade_end_ms, from_hz: OPEN_HP_HZ, to_hz: RIDES_HP_HZ });
        m.bass_swap = Some(BassSwap { at_ms: bar - beat / 2, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
        m.reason = if at == last { "the first kick on the last drum hit" } else { "the first kick after the shout" }.into();
        return Some(m);
    }

    // A light drum pickup can fill one old bar under a held note.
    // Bring it up before the call and leave a clean beat for the bass.
    let beats = (4.0 * beat as f64 / next as f64).round() as i64;
    let fill = beats * next;
    let call = hit - b.vocal_start_ms;
    let from = hit - fill;
    let end = last + 4 * beat;
    if hit.abs_diff(b.drop_ms) > STEP as u64 || !(next..=3 * next).contains(&call) || from < b.silence_start_ms
        || !(4..=8).contains(&beats) || fill.abs_diff(4 * beat) > (STEP / 2) as u64
        || end < a.silence_end_ms || a.vocals.iter().any(|v| v.end_ms > end)
        || lead(last, last + 2 * beat)? < 0.6 || first_lead(b)?.abs_diff(b.vocal_start_ms) > STEP as u64
        || active(levels(head.part(ear::BASS), 0, from as f64, (hit - STEP) as f64)?, b.lufs - LEAD_UNDER_DB) > 0.0
        || lead(end - call, end)? > 0.25 || no_drums(b, from as f64, (hit - call) as f64)
        || drums_on(a, (last + STEP) as f64, (end - call) as f64) {
        return None;
    }
    let mut m = carried_pickup(from, end, fill, beat, next);
    m.in_fade_end_ms = fill / 2;
    m.out_fade_start_ms = fill - call;
    m.out_fade_end_ms = fill + beat / 3;
    m.high_pass = Some(Sweep { start_ms: fill - beat, end_ms: m.out_fade_end_ms, from_hz: OPEN_HP_HZ, to_hz: 450.0 });
    let window = Window { start_ms: fill, end_ms: (fill + 3 * next).min(m.duration_ms) };
    let band = |db| Some(BandMove { window, db });
    m.in_eq = Some(DeckEq { low: None, mid: band(-2.0), high: band(-3.0) });
    m.reason = "a drum pickup under the last note".into();
    Some(m)
}

/// If an instrumental groove repeats for four or more bars, bring
/// its final two under the band and land the drop on its last hit.
fn last_riff(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, beat: i64, next: i64) -> Option<TransitionPlan> {
    let hit = b.drop_ms;
    let bar = 4 * next;
    if hit != b.intro_end_ms || hit < 4 * bar || sings_after(a, (at - 4 * beat) as f64)
        || heard_singing(a, a.tail.as_ref(), true, at as f64)?
        || sings_before(b, (hit + bar) as f64) || !bridge::fades_away(a, at, a.silence_end_ms)
        || no_drums(b, b.silence_start_ms as f64, hit as f64) || first_lead(b).is_some_and(|t| t < hit + bar) {
        return None;
    }
    let from = attack(&b.intro_beats, (hit - 2 * bar) as f64)? as i64;
    let hit = attack(&b.intro_beats, hit as f64)? as i64;
    let fill = hit - from;
    if !cued(b, from as f64, 0.0) || fill < 3 * beat || fill < bar { return None; }
    let mut m = carried_pickup(from, at, fill, beat, beat / 2);
    m.in_fade_end_ms = fill - beat / 2;
    m.out_fade_start_ms = fill - beat / 2;
    m.out_fade_end_ms = fill + 2 * beat;
    m.high_pass = Some(Sweep { start_ms: fill - beat, end_ms: m.out_fade_end_ms, from_hz: OPEN_HP_HZ, to_hz: 360.0 });
    let band = |db| Some(BandMove { window: Window { start_ms: fill - bar, end_ms: fill }, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-4.0), high: band(-3.0) });
    m.reason = "the new groove on the last accent".into();
    Some(m)
}

fn carried_pickup(from: i64, at: i64, fill: i64, beat: i64, swap: i64) -> TransitionPlan {
    let mut m = handover(TransitionKind::ReverbWash, (at - fill) as f64, 0.0, from as f64, fill as f64 + ROOM_MS);
    m.bass_swap = Some(BassSwap { at_ms: fill - swap, len_ms: swap, cut_hz: BASS_CUT_HZ });
    let send = Window { start_ms: fill - 3 * beat, end_ms: fill };
    m.reverb = Some(Reverb { wet_db: -5.0, decay_s: 3.8, ..short_room(send) });
    m
}

/// A slower groove can start on the final crash. Play the quiet
/// introduction over the fill and let the next snare answer it.
pub(super) fn last_crash(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis, beat: i64, kick: i64) -> Option<TransitionPlan> {
    let a = p.a;
    let hit = a.outro_beats.iter().rev().find(|x| x.sure && x.downbeat)?.at_ms;
    let cue = b.silence_start_ms;
    let lead = kick - cue;
    let start = hit - lead;
    if old.reverb?.freeze_ms == 0 || old.in_start_ms.abs_diff(kick) > STEP as u64
        || a.exit_ms <= 0 || hit.abs_diff(a.exit_ms) > 35 || hit.abs_diff(old.out_start_ms + old.in_fade_end_ms + 4 * beat) > 35
        || !(4 * beat..=12 * beat).contains(&lead) || start < a.silence_start_ms || sings_after(a, start as f64)
        || !exposed_hit(b, kick as f64, beat as f64) || !no_drums(b, cue as f64, (kick - STEP) as f64)
        || !drums_on(a, (hit - 4 * beat) as f64, hit as f64) {
        return None;
    }
    let head = b.head.as_ref()?;
    let intro = |x| levels(x, 0, cue as f64, (kick - STEP) as f64);
    if active(intro(&head.levels)?, b.lufs - 24.0) < 0.5
        || active(intro(head.part(ear::VOICE))?, b.lufs - LEAD_UNDER_DB) > 0.0 {
        return None;
    }
    if let Some(m) = ride_fill(p, b, hit, kick, beat) { return Some(m); }
    let mut m = handover(TransitionKind::ReverbWash, start as f64, 0.0, cue as f64, lead as f64 + ROOM_MS);
    m.in_fade_end_ms = lead - beat;
    m.out_fade_start_ms = lead - beat / 2;
    m.out_fade_end_ms = lead + 5 * beat / 3;
    let window = Window { start_ms: lead - 4 * beat, end_ms: lead };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-3.0), high: band(-5.0) });
    let send = Window { start_ms: lead - 3 * beat, end_ms: lead + beat / 5 };
    m.reverb = Some(Reverb { wet_db: -4.5, low_cut_hz: 370.0, ..short_room(send) });
    m.reason = "the slower beat on the final crash".into();
    Some(m)
}

/// When the outro is all drums, move the two tempos closer through
/// the fill. Bring in four bars of melody with the new kit held down,
/// then release the snare into the crash. The two grids never lock.
fn ride_fill(p: &Pair, b: &TrackAnalysis, hit: i64, kick: i64, beat: i64) -> Option<TransitionPlan> {
    let a = p.a;
    let limit = tempo_limit(p.s);
    if !p.s.bass_swap || !p.s.keep_pitch || p.room.slows.is_some() || limit <= 0.0
        || kick > b.silence_start_ms + MAX_SKIP_MS { return None; }
    let to = 1.0 - OLD_SLOWER.min(limit);
    let speed = 1.0 + limit;
    let beat_gap = a.bpm * to / (b.bpm * speed);
    if !(1.0..=1.04).contains(&beat_gap) { return None; }
    let bar = bar_ms(b);
    let land = b.intro_beats.iter().find(|x| x.sure && x.downbeat
        && (x.at_ms as f64 - kick as f64 - 4.0 * bar).abs() <= 35.0)?.at_ms;
    // Move at most one percent per bar, then let the fill resolve.
    let hand = 9 * 4 * beat;
    let start = hit - (hand as f64 * (1.0 + to) / 2.0).round() as i64;
    let delay = hand - ((land - kick) as f64 / speed).round() as i64;
    let len = hand + ROOM_MS as i64;
    let first = first_lead(b).map_or(b.vocal_start_ms, |t| t.min(b.vocal_start_ms));
    if delay < 0 || start < a.silence_start_ms + MIN_FADE_MS || sings_after(a, start as f64)
        || !in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), start as f64, hit as f64, beat as f64)
        || !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), kick as f64, land as f64, bar / 4.0)
        || ((first - land) as f64) < bar || !drums_on(a, start as f64, hit as f64)
        || no_drums(b, kick as f64, land as f64) || len > p.room.max_len
        || kick + ((len - delay) as f64 * speed).ceil() as i64 > p.room.in_dur { return None; }
    let mut m = handover(TransitionKind::ReverbWash, start as f64, delay as f64, kick as f64, len as f64);
    m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: hand }, to });
    m.tempo_ratio = speed;
    return_to_tempo(&mut m, b, easing_bars(speed).round());
    m.in_fade_end_ms = hand - 3 * beat;
    m.out_fade_start_ms = hand - beat / 2;
    m.out_fade_end_ms = hand + 3 * beat / 2;
    m.held_back = Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: hand - 3 * beat / 2, db: -22.0 });
    m.bass_swap = Some(BassSwap { at_ms: hand - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: hand - 5 * beat, end_ms: hand + beat / 3 };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-4.0), high: band(-6.0) });
    let send = Window { start_ms: window.start_ms, end_ms: hand + beat / 5 };
    m.reverb = Some(Reverb { wet_db: -5.0, decay_s: 3.8, low_cut_hz: 370.0, ..short_room(send) });
    m.reason = "four bars under the fill, the slower kit on the crash".into();
    Some(m)
}

/// Keep the last drum fill playing through an exposed first word.
/// When the band is still going, a loud reverb tail can mask the
/// consonants without carrying the pulse.
pub(super) fn carry_fill(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64) -> Option<TransitionPlan> {
    let at = b.vocal_start_ms - old.in_start_ms;
    let word = old.out_start_ms + at;
    let end = at + 5 * beat / 4;
    if old.in_delay_ms > 0 || old.bass_swap.is_none() || old.fader_ride.is_some() || old.high_pass.is_some()
        || old.low_pass.is_some() || old.in_start_ms > b.silence_start_ms + Edge::LEVEL_MS
        || !old.reverb.is_some_and(|r| r.decay_s >= ROOM_DECAY_S && !r.fill_break && r.freeze_ms == 0)
        // A fill can answer a short pickup. Give a longer riff its own phrase.
        || !(beat..=4 * beat).contains(&at) || at.abs_diff(old.out_fade_end_ms) > beat as u64 || old.in_fade_end_ms > at
        || end + old.out_start_ms > a.stop_ms || at + 4 * beat > old.duration_ms
        || sings_after(a, old.out_start_ms as f64) || !strong_pickup(b)
        || !no_drums(b, old.in_start_ms as f64, (b.vocal_start_ms + 2 * beat) as f64) {
        return None;
    }
    // A single crash over a fading guitar isn't a running groove.
    let tail = a.tail.as_ref()?;
    let from = a.duration_ms - tail.levels.len() as i64 * STEP;
    let low = levels(tail.part(ear::BASS), from, (word - 2 * beat) as f64, word as f64)?;
    let to = (old.out_start_ms + end) as f64;
    let voice = levels(tail.part(ear::VOICE), from, (word - beat) as f64, to)?;
    if active(low, a.lufs - NO_DRUMS_DB) < 0.5 || !drums_on(a, word as f64, to) || active(voice, a.lufs - LEAD_UNDER_DB) > 0.0 {
        return None;
    }
    let mut m = old.clone();
    m.in_fade_end_ms = at;
    m.out_fade_start_ms = at - beat / 2;
    m.out_fade_end_ms = end;
    m.high_pass = Some(Sweep { start_ms: at - beat, end_ms: end, from_hz: 24.0, to_hz: 480.0 });
    let send = Window { start_ms: (at - 2 * beat).max(0), end_ms: at };
    m.reverb = Some(Reverb { wet_db: -5.5, decay_s: 2.7, low_cut_hz: 370.0, ..short_room(send) });
    let window = Window { start_ms: at, end_ms: at + 4 * beat };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -2.5 });
    m.reason = "last drum fill under the opening voice".into();
    Some(m)
}

/// A quiet instrumental pickup is safe under the last line when it
/// has no beat of its own. Land its first kick on the closing strike
/// instead of waiting a beat in the reverb after a cold stop.
pub(super) fn meet_stop(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis, pulse: f64, next: f64, hit: i64) -> Option<TransitionPlan> {
    let a = p.a;
    if !p.s.bass_swap || old.reverb?.freeze_ms != 0 || old.in_start_ms.abs_diff(hit) > STEP as u64
        || next < 1.1 * pulse || !(4.0..=12.0).contains(&(hit as f64 / next))
        || sings_before(b, hit as f64 + 4.0 * next) || !no_drums(b, 0.0, hit as f64 - STEP as f64) {
        return None;
    }
    let head = b.head.as_ref()?;
    let before = |x| levels(x, 0, 0.0, (hit - STEP) as f64);
    // Use the block containing the attack. Rounding to the next
    // block can skip a short kick entirely.
    let drum = *head.part(ear::DRUMS).get((hit / STEP) as usize)?;
    if active(before(&head.levels)?, b.lufs - 10.0) > 0.1
        || active(before(head.part(ear::VOICE))?, b.lufs - LEAD_UNDER_DB) > 0.0
        || -0.5 * f32::from(drum) < b.lufs + LOUD_DB {
        return None;
    }
    let at = attack(&a.outro_beats, a.stop_ms as f64)?;
    let strike = at.round() as i64;
    let beat = pulse.round() as i64;
    let lead = ((hit + beat - 1) / beat + 1) * beat;
    if !(1..=3).all(|n| attack(&a.outro_beats, at - n as f64 * pulse).is_some())
        || !drums_on(a, at - 2.0 * pulse, at) || sings_after(a, at - pulse)
        || a.vocals.iter().any(|v| v.end_ms > strike - beat)
        || old.out_start_ms + old.in_delay_ms < strike + beat / 2 || a.silence_end_ms < strike + beat / 6 {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, (strike - lead) as f64, (lead - hit) as f64, 0.0, (lead + hit) as f64);
    m.in_fade_end_ms = m.in_delay_ms + hit / 2;
    m.out_fade_start_ms = lead - 3 * beat / 4;
    m.out_fade_end_ms = lead + beat / 6;
    m.bass_swap = Some(BassSwap { at_ms: lead - beat / 2, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
    let send = Window { start_ms: lead - 4 * beat, end_ms: lead - beat / 3 };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 3.2, low_cut_hz: 370.0, freeze_ms: 3 * beat, ..short_room(send) });
    m.reason = "first kick on the last hit, pickup under the final line".into();
    Some(m)
}

/// Two slower beats take the place of three. Check the three shared
/// attacks over the whole incoming bar. Only a bare kit can play this
/// figure through a fading refrain without competing with its harmony.
pub(super) fn drum_reply(p: &Pair, b: &TrackAnalysis, pulse: f64, next: f64, hit: i64) -> Option<TransitionPlan> {
    let a = p.a;
    if !p.s.bass_swap || (2.0 * next - 3.0 * pulse).abs() > 0.05 * pulse || hit < 0 || hit as f64 >= pulse
        || sings_before(b, hit as f64 + 6.0 * next) || !drums_on(a, a.exit_ms as f64 - 6.0 * pulse, a.exit_ms as f64) {
        return None;
    }
    let at = attack(&a.outro_beats, a.exit_ms as f64)?;
    let t = |n: f64| (n * pulse).round() as i64;
    let head = b.head.as_ref()?;
    let part = |k| levels(head.part(k), 0, hit as f64, hit as f64 + 4.0 * next).map(power);
    let kit = part(ear::DRUMS)?;
    if kit < 10.0_f64.powf((b.lufs + LOUD_DB) as f64 / 10.0)
        || part(ear::BAND)? + part(ear::BASS)? + part(ear::VOICE)? > 0.2 * kit
        || a.vocals.iter().any(|v| v.end_ms > at as i64)
        || heard_singing(a, a.tail.as_ref(), true, at + pulse)? {
        return None;
    }
    for i in 0..=2 {
        let old = attack(&a.outro_beats, at - (6 - 3 * i) as f64 * pulse)?;
        let new = attack(&b.intro_beats, hit as f64 + (2 * i) as f64 * next)?;
        if (old - (at - 6.0 * pulse) - (new - hit as f64)).abs() > 35.0 { return None; }
    }
    let mut m = handover(TransitionKind::MixRampFade, at - 8.0 * pulse, (t(2.0) - hit) as f64, 0.0, 20.0 * pulse);
    m.in_fade_end_ms = m.in_delay_ms + t(3.0);
    m.out_fade_start_ms = t(8.0);
    m.out_fade_end_ms = t(10.25);
    m.bass_swap = Some(BassSwap { at_ms: t(7.5), len_ms: t(0.5), cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: t(2.75), end_ms: t(6.25) };
    m.out_eq = Some(DeckEq { high: Some(BandMove { window, db: -9.0 }), mid: None, low: None });
    let send = Window { start_ms: t(5.5), end_ms: t(8.25) };
    m.reverb = Some(Reverb { wet_db: -5.0, decay_s: 3.2, low_cut_hz: 370.0, freeze_ms: t(1.75), ..short_room(send) });
    m.reason = "opening drums two to three under the fading refrain".into();
    Some(m)
}

/// One exposed word over the last hit. Let the room carry its decay
/// and answer on beat four, with one pass through the vocal sample.
/// The fade detector can end the vocal at the hit itself, so also
/// check the recorded voice and drums across the final bar.
pub(super) fn after_last_word(p: &Pair, b: &TrackAnalysis, pulse: f64, next: f64) -> Option<TransitionPlan> {
    let a = p.a;
    if !p.s.bass_swap || !a.vocals.is_empty() || a.exit_ms != 0 || p.room.slows.is_some()
        || a.vocal_end_ms <= 0 || b.vocal_start_ms <= 0 || b.drop_ms <= 0 {
        return None;
    }
    let last = a.outro_beats.iter().rfind(|x| x.sure)?;
    let beat = pulse.round() as i64;
    let bar = (4.0 * pulse).round() as i64;
    let at = last.at_ms + bar;
    let ending = bar_at(&a.outro_bars, last.at_ms as f64 + pulse / 2.0)?;
    if !last.downbeat || !(0..=beat).contains(&(a.silence_end_ms - at))
        || ending.voice < 0.5 || ending.pulse > 0.4 || !heard_singing(a, a.tail.as_ref(), true, last.at_ms as f64)?
        || heard_singing(a, a.tail.as_ref(), true, (at - beat) as f64)?
        || drums_on(a, (at - 2 * beat) as f64, at as f64) || !drums_on(a, (last.at_ms - bar) as f64, last.at_ms as f64) {
        return None;
    }
    let cue = build(b, next, b.head.as_ref()?)?;
    // build() checks both copies of the vocal when an earlier one exists.
    if !sings_before(b, cue as f64) { return None; }
    let hit = attack(&b.intro_beats, cue as f64)? as i64;
    // A longer crossfade here would leak the end of the previous copy.
    let pickup = (next / 8.0).round() as i64;
    let start = last.at_ms - 2 * beat;
    let hand = at - beat - start;
    let duration = hand + (12.0 * next).round() as i64;
    if hit - pickup < b.silence_start_ms || pickup >= hand || hit + duration - hand > p.room.in_dur { return None; }
    let mut m = handover(TransitionKind::MixRampFade, start as f64, (hand - pickup) as f64, (hit - pickup) as f64, duration as f64);
    m.in_fade_end_ms = hand - (next / 20.0).round() as i64;
    m.out_fade_start_ms = hand - beat;
    m.out_fade_end_ms = hand + 2 * beat / 3;
    m.bass_swap = Some(BassSwap { at_ms: hand - 2 * beat / 3, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: 0, end_ms: 2 * beat };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-4.0), high: band(-10.0) });
    let send = Window { start_ms: beat, end_ms: 3 * beat + beat / 3 };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 3.8, low_cut_hz: 370.0, freeze_ms: 3 * beat, ..short_room(send) });
    let window = Window { start_ms: hand, end_ms: hand + (6.0 * next).round() as i64 };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -1.5 });
    m.reason = "one pass through the vocal pickup after the final word".into();
    Some(m)
}

/// A repeating instrumental can enter at three beats to four. Let its
/// first change land on the cold stop after four complete outgoing bars.
fn three_against_four(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, beat: f64, next: f64) -> Option<TransitionPlan> {
    let speed = 3.0 * next / (4.0 * beat);
    if (speed - 1.0).abs() > 0.02_f64.min(tempo_limit(s)) || a.stop_ms <= 0 || a.gap_ms > 0
        || sings_before(b, b.drop_ms as f64 + 4.0 * next) || s.previous == Some(TransitionKind::MixRampFade) {
        return None;
    }
    let drop = attack(&b.intro_beats, b.drop_ms as f64)?;
    let i = b.intro_bars.iter().position(|x| (x.start_ms as f64 - drop).abs() < 0.15 * next)?;
    let intro = &b.intro_bars[..i];
    let change = &b.intro_bars[i];
    if intro.len() < 4 || change.change < 0.65 || !kick(change)
        || intro.iter().any(|x| !kick(x) || x.voice > 0.1 || x.change > 0.25 || x.repeat1.is_none_or(|v| v < 0.50)) {
        return None;
    }
    let end = a.outro_beats.iter().rfind(|x| x.downbeat && x.at_ms.abs_diff(a.stop_ms) as f64 <= 0.25 * beat)?.at_ms;
    let start = end as f64 - 20.0 * beat;
    let cue = drop - 12.0 * next;
    // Both records must hold the pattern. A matching average BPM
    // alone won't keep the kicks together every fourth beat.
    let on = |beats: &[crate::types::Beat], t: f64| attack(beats, t).is_some();
    if cue < b.silence_start_ms as f64 || cue - b.silence_start_ms as f64 > MAX_SKIP_MS as f64
        || start < a.silence_start_ms as f64 || !drums_on(a, start + 4.0 * beat, end as f64)
        || !(0..4).all(|n| on(&a.outro_beats, start + (4 * n + 4) as f64 * beat) && on(&b.intro_beats, cue + (3 * n) as f64 * next))
        || a.vocals.iter().any(|v| v.end_ms > end) || !sings_after(a, start + 4.0 * beat) {
        return None;
    }
    let at = |n: f64| (n * beat).round() as i64;
    let release = at(20.3).min(room.out_dur - start.round() as i64);
    let duration = at(30.5);
    if release < at(20.0) || duration > room.max_len || drop + 12.0 * next > room.in_dur as f64
        || Ending::of(a, room.out_dur).skipped(end as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, start, 4.0 * beat, cue, duration as f64);
    m.tempo_ratio = speed;
    m.keep_pitch = true;
    m.bend = Some(Bend { start_ms: at(20.0), end_ms: at(29.5) });
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = at(14.5);
    m.out_fade_start_ms = at(18.5);
    m.out_fade_end_ms = release;
    m.bass_swap = Some(BassSwap { at_ms: at(18.85), len_ms: at(0.925), cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: at(16.75), end_ms: at(20.0) };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-1.0), high: band(-5.0) });
    m.takeover_ms = Some(at(20.0));
    m.reason = "three beats to four into the opening change".into();
    Some(m)
}

/// Six beats under the old groove, then the new drummer plays alone.
/// Only separate the drums if they compete for a quarter of that time.
/// Otherwise the filter softens the attack of the riff too.
fn crowded(old: &[u8], new: &[u8], a: f32, b: f32) -> bool {
    let mut both = 0;
    let range = new.len() / 2..new.len() * 7 / 8;
    let count = range.len();
    for i in range {
        let j = i * old.len() / new.len();
        if -0.5 * f32::from(new[i]) > b - 10.0 && -0.5 * f32::from(old[j]) > a - 10.0 {
            both += 1;
        }
    }
    count > 0 && both * 4 >= count
}

#[derive(Clone, Copy, PartialEq)]
enum Entrance {
    Build,
    /// Wordless backing at least 4 dB below the drums. Keep the
    /// drum attacks intact under the incoming vocal sample.
    Backing,
    Reply,
    Fill { crowded: bool },
    Claps,
    Call,
}

/// Decide how much of the build can play over the old groove. A
/// continuous drum roll can carry an exposed first word on its own.
/// A few scattered claps need the old drums almost up to the drop.
fn entrance(a: &TrackAnalysis, b: &TrackAnalysis, start: f64, cross: f64, cue: i64, next: f64) -> Option<(Entrance, bool)> {
    let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
    let first = (a.duration_ms - tail.part(ear::VOICE).len() as i64 * STEP).max(0);
    let voice = levels(tail.part(ear::VOICE), first, start, cross)?;
    let old = levels(tail.part(ear::DRUMS), first, start, cross)?;
    let hit = b.drop_ms as f64;
    let new = levels(head.part(ear::DRUMS), 0, cue as f64, hit)?;
    let drums = active(new, b.lufs - 10.0);
    if drums > 0.2 && !in_grid((b.intro_grid_from_ms, b.intro_grid_to_ms), cue as f64, hit, next) { return None; }
    let humming = active(voice, a.lufs - 12.0) > 0.4;
    if humming && !sings_before(b, cue as f64) { return None; }
    let shape = if sings_before(b, hit) {
        let lead = (b.drop_ms - b.vocal_start_ms) as f64 / next;
        if (0.5..2.5).contains(&lead) && drums >= 0.5 {
            Entrance::Call
        } else if (0.5..4.0).contains(&lead) && solo_pickup(b) {
            return None;
        } else if lead < 1.0 && drums > 0.1 && power(new) > power(levels(head.part(ear::BAND), 0, cue as f64, hit)?) {
            Entrance::Claps
        } else if humming && power(old) > 2.5 * power(voice) {
            Entrance::Backing
        } else {
            Entrance::Build
        }
    } else if power(new) > 10f64.powf(f64::from(b.lufs - 6.0) / 10.0) {
        return None;
    } else if drums >= 0.25 && (active(old, a.lufs - 9.0) > 0.4 || a.stability < 0.75) {
        Entrance::Fill { crowded: crowded(old, new, a.lufs, b.lufs) }
    } else if active(&voice[..voice.len() / 2], a.lufs - LEAD_UNDER_DB) >= 0.4 {
        // A line missed by the timestamps may still occupy the first
        // two bars. Let the last two bars answer it.
        Entrance::Reply
    } else {
        Entrance::Build
    };
    Some((shape, humming))
}

/// When the beat cuts out for the last bar of a repeated vocal,
/// answer the outgoing hook with that call at its recorded tempo.
/// The last chord trails under it, clear of the incoming bass.
fn exposed_call(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: f64, next: f64, cross: f64) -> Option<TransitionPlan> {
    let head = b.head.as_ref()?;
    let hit = b.drop_ms as f64;
    let call = hit - 4.0 * next;
    // The voice can start before the drums let go. Open in a rest
    // half a bar earlier so the pickup keeps its first consonant.
    let entry = call - 2.0 * next;
    let voice = head.part(ear::VOICE);
    let kit = head.part(ear::DRUMS);
    if beat >= next || !no_drums(b, call, hit - STEP as f64)
        || active(levels(kit, 0, call - 4.0 * next, call)?, b.lufs - NO_DRUMS_DB) < 0.5
        || active(levels(voice, 0, entry - next, entry)?, b.lufs - LEAD_UNDER_DB) > 0.0
        || active(levels(voice, 0, call, hit)?, b.lufs - LEAD_UNDER_DB) < 0.5 {
        return None;
    }
    let time = |beats: f64| (beats * beat).round() as i64;
    let hand = time(4.0);
    let start = attack(&a.outro_beats, cross - 4.0 * beat)? as i64 - hand;
    let pickup = (5.0 * next / 6.0).round() as i64;
    let from = entry.round() as i64 - pickup;
    let tail = time(4.4);
    let length = hand + (12.0 * next).round() as i64;
    if from < b.silence_start_ms || from - b.silence_start_ms > MAX_SKIP_MS || pickup >= hand
        || start < a.silence_start_ms || start + tail > room.out_dur || length > room.max_len
        || from + length - (hand - pickup) > room.in_dur
        || Ending::of(a, room.out_dur).skipped((start + tail) as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    let mut m = handover(TransitionKind::ReverbWash, start as f64, (hand - pickup) as f64, from as f64, length as f64);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = hand - (next / 4.0).round() as i64;
    m.out_fade_start_ms = time(2.25);
    m.out_fade_end_ms = tail;
    m.high_pass = Some(Sweep { start_ms: time(1.75), end_ms: time(6.0), from_hz: 24.0, to_hz: 690.0 });
    let send = Window { start_ms: time(1.75), end_ms: time(3.75) };
    m.reverb = Some(Reverb { wet_db: -9.0, decay_s: 2.2, low_cut_hz: 370.0, ..short_room(send) });
    m.takeover_ms = Some(hand);
    m.reason = "last chord under the exposed call before the drop".into();
    Some(m)
}

pub(in crate::automix::plan) fn across_tempos(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    if s.style != MixStyle::Dj || !s.filter_effects || !s.beat_match || !s.bass_swap || !s.keep_pitch
        || room.slows.is_some() || !(1..=Edge::LEVELS as i64 * STEP).contains(&b.drop_ms)
        || !grid_ok(a) || !grid_ok(b) || bar_beats(a) != 4 || bar_beats(b) != 4 || !(a.lufs > -60.0 && b.lufs > -60.0) {
        return None;
    }
    let beat = beat_of(a)?.0;
    let next = beat_of(b)?.0;
    if let Some(m) = three_against_four(a, b, room, s, beat, next) {
        return Some(m);
    }
    let beats = if beat > next { 12.0 } else { 24.0 };
    let speed = 16.0 * next / (beats * beat);
    if (speed - 1.0).abs() > NEXT_FREE.min(tempo_limit(s)) + 1e-6 { return None; }
    let speed = if (speed - 1.0).abs() < 0.0005 { 1.0 } else { speed };
    let pulse = next / speed;
    let cue = build(b, next, b.head.as_ref()?)?;
    let hit = b.drop_ms as f64;
    let run = (hit - cue as f64) / speed;
    let end = Ending::of(a, room.out_dur);
    let grid = Bars::leaving(a, beat);
    let aim = end.leave(0.0);
    let mut cross = grid.near(aim);
    if cross > end.music_end + 0.2 * beat { cross = grid.before(aim); }
    let start = cross - run;
    if sings_after(a, start - beat) || !drums_on(a, start, cross) || !alive(a, start, cross)
        || bar_at(&a.outro_bars, cross - beat).is_some_and(|x| x.level_db < EFFECT_SOURCE_DB)
        || (start - grid.near(start)).abs() > 0.2 * beat
        || !in_grid((a.outro_grid_from_ms, a.outro_grid_to_ms), start, cross - beat, beat) {
        return None;
    }

    let (shape, humming) = entrance(a, b, start, cross, cue, next)?;
    // Backing requires a vocal already present at the cue. build()
    // verified that it repeats, including the last syllable.
    if shape == Entrance::Backing && s.previous != Some(TransitionKind::ReverbWash) {
        if let Some(mut m) = exposed_call(a, b, room, beat, next, cross) {
            m.in_gain_db = loudness_trim(Some(a), Some(b), s);
            return Some(m);
        }
    }
    let kind = if shape == Entrance::Call { TransitionKind::FilterOut } else { TransitionKind::EchoOut };
    if s.previous == Some(kind) { return None; }
    let (time, from, bars) = match shape {
        Entrance::Call => (cross - 6.25 * pulse, hit - 4.75 * next, 1),
        Entrance::Fill { .. } | Entrance::Reply => (cross - 10.0 * pulse, hit - 8.5 * next, 2),
        _ => (start - 2.0 * beat, (cue as f64 - 0.48 * next).max(b.silence_start_ms as f64), 4),
    };
    if from - b.silence_start_ms as f64 > MAX_SKIP_MS as f64 || sings_after(a, time) {
        return None;
    }
    let hand = (cross - time).round() as i64;
    let back = |n: f64| (hand as f64 - n * pulse).round() as i64;
    let delay = cross - time - (hit - from) / speed;
    let length = back(-6.0);
    if time < a.silence_start_ms.max(0) as f64 || delay < 0.0 || length > room.max_len
        || from + (length as f64 - delay) * speed > room.in_dur as f64 {
        return None;
    }
    let mut m = handover(kind, time, delay, from, length as f64);
    m.tempo_ratio = speed;
    if speed != 1.0 { return_to_tempo(&mut m, b, easing_bars(speed)); }
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = match shape {
        Entrance::Call => back(2.75),
        Entrance::Fill { .. } | Entrance::Reply => back(6.0),
        _ => (2.0 * beat + 0.2 * next).round() as i64,
    };
    let open = from + (m.in_fade_end_ms - m.in_delay_ms) as f64 * speed;
    if m.in_fade_end_ms <= m.in_delay_ms || bars < 4 && first_lead(b).is_some_and(|t| (t as f64) < open) { return None; }
    let (exit, fade, sweep, hz) = match shape {
        Entrance::Call => (1.6, 1.0, 1.6, 750.0),
        Entrance::Claps => (0.3, 0.95, 1.7, 750.0),
        Entrance::Fill { .. } => (2.1, 1.05, 2.4, 1090.0),
        _ => (0.6, 0.9, 3.2, 1090.0),
    };
    let leave = back(exit).min(room.out_dur - m.out_start_ms);
    if leave <= m.in_fade_end_ms || (leave as f64) < sweep * pulse
        || end.skipped((m.out_start_ms + leave) as f64) > MAX_SKIP_MS as f64 { return None; }
    m.out_fade_start_ms = leave - (fade * pulse).round() as i64;
    m.out_fade_end_ms = leave;
    let len_ms = (0.22 * pulse).round() as i64;
    m.bass_swap = Some(BassSwap { at_ms: leave - len_ms, len_ms, cut_hz: 180.0 });
    m.high_pass = Some(Sweep { start_ms: leave - (sweep * pulse).round() as i64, end_ms: leave, from_hz: 24.0, to_hz: hz });
    m.takeover_ms = Some(hand);
    m.reason = format!("{bars} {} across tempos at {:.1} BPM", if bars == 1 { "bar" } else { "bars" }, b.bpm * speed);
    if shape == Entrance::Backing { m.reason += ", backing under the vocal pickup"; }
    // Timed lyrics can end before a long backing hum. Change to the
    // instrumental only in a measured rest before the next voice.
    if humming && shape != Entrance::Backing && s.part_singers && can_hold_singers() {
        let until = m.out_start_ms + m.in_delay_ms;
        m.out_unsung_from_ms = (m.out_start_ms + STEP..=until).step_by(STEP as usize).find(|&at| {
            sings_over(a, a.tail.as_ref(), true, at as f64, crate::automix::trust::REST_DB) == Some(false)
        });
    }
    if shape == Entrance::Call || sings_before(b, cue as f64 + next) {
        let (end_ms, db) = if shape == Entrance::Call {
            (back(0.5), -1.6)
        } else {
            (m.in_fade_end_ms + (8.0 * pulse).round() as i64, if humming { -4.0 } else { -3.5 })
        };
        let window = Window { start_ms: m.in_fade_end_ms, end_ms };
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db });
    }
    layer(&mut m, shape, hand, (beat, pulse), humming, sings_before(b, hit));
    // A hum is thinned and repeated on purpose. Part of a line is not an accent.
    if let Some(echo) = m.echo.filter(|_| !humming) {
        m.echo = echo.send.and_then(|send| answer::whole(&m, a, send)).map(|send| Echo { send: Some(send), ..echo });
        if m.echo.is_none() {
            if s.previous == Some(TransitionKind::FilterOut) { return None; }
            m.kind = TransitionKind::FilterOut;
        }
    }
    Some(m)
}

/// Shape the outgoing band around the pickup. All the accents are
/// timed back from the new downbeat, even when the old beat differs.
fn layer(m: &mut TransitionPlan, shape: Entrance, hand: i64, (beat, pulse): (f64, f64), humming: bool, sung: bool) {
    let back = |n: f64| (hand as f64 - n * pulse).round() as i64;
    m.held_back = match shape {
        Entrance::Fill { crowded: true } => Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: m.out_fade_end_ms, db: -12.0 }),
        Entrance::Claps => Some(HeldBack { part: Part::Drums, from_ms: 0, at_ms: back(1.4), db: -15.0 }),
        _ => None,
    };
    let (window, mid, high) = match shape {
        Entrance::Call => (Window { start_ms: back(4.75), end_ms: back(2.0) }, -4.5, -3.0),
        Entrance::Reply => (Window { start_ms: back(8.0), end_ms: back(4.0) }, -4.0, -1.5),
        Entrance::Fill { .. } => (Window { start_ms: 0, end_ms: back(7.0) }, -4.0, -8.0),
        Entrance::Backing => (Window { start_ms: 0, end_ms: (2.0 * beat).round() as i64 }, -15.0, -2.0),
        _ => {
            let mid = if m.out_unsung_from_ms.is_some() { -5.0 } else if humming { -17.0 } else if sung { -7.0 } else { -4.0 };
            (Window { start_ms: 0, end_ms: (3.0 * beat).round() as i64 }, mid, if humming { -1.0 } else { -1.5 })
        }
    };
    m.out_eq = Some(DeckEq { mid: Some(BandMove { window, db: mid }), high: Some(BandMove { window, db: high }), low: None });
    // Send a single accent into the echo at the new tempo. A drum
    // fill leaves space for it just before the bass changes hands.
    let (send, wet_db) = match shape {
        Entrance::Call => return,
        Entrance::Claps => (Window { start_ms: back(2.7), end_ms: back(1.6) }, -9.0),
        Entrance::Fill { .. } => (Window { start_ms: back(4.1), end_ms: back(2.95) }, -7.0),
        _ => (Window { start_ms: (0.25 * beat).round() as i64, end_ms: (1.55 * beat).round() as i64 }, if shape == Entrance::Backing { -15.0 } else { -9.5 }),
    };
    m.echo = Some(Echo {
        delay_ms: echo_delay(pulse).round() as i64, send: Some(send), feedback: if shape == Entrance::Backing { 0.44 } else { 0.6 },
        band: Some(Band { low_hz: 410.0, high_hz: 4200.0 }), wet_db, duck: None,
    });
}
