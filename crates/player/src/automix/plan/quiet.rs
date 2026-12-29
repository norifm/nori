//! Let a quiet opening gather momentum before the old song lets go.

use super::{Ending, Room, bar_beats, bridge::Levels, ear::{BAND, DRUMS}, forecast::{Descent, descent, masked}, handoff::attack_after, low_pass, moves, soften};
use crate::automix::mixer::{LIFT_RELEASE_MS, RIDE_MOST_DB, deck_gains};
use crate::types::{BandMove, BassSwap, DeckEq, Edge, FaderRide, MixStyle, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

const STEP: i64 = Edge::LEVEL_MS;

/// Put the last beat where the band played it. A measured stop can
/// be a fraction of a beat late and a final cymbal may have no attack.
fn last_beat(a: &TrackAnalysis, end: i64, beat: f64) -> i64 {
    let mut offsets = [0.0; 16];
    let mut n = 0;
    for x in a.outro_beats.iter().rev().filter(|x| x.sure && (end - 8_000..=end).contains(&x.at_ms)).take(offsets.len()) {
        let distance = (end - x.at_ms) as f64;
        offsets[n] = (distance / beat).round() * beat - distance;
        n += 1;
    }
    if n < 4 { return end; }
    let offset = *offsets[..n].select_nth_unstable_by(n / 2, f64::total_cmp).1;
    end + offset.round() as i64
}

/// A beat match can finish with the new song still several bars
/// away from its drums. Bring the quiet bars under the old phrase,
/// then meet the first downbeat with a sustained pulse. The old
/// recording can ring out after the two clocks have met.
pub(super) fn through_build(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let mut bend = m.bend?;
    let ride = m.fader_ride?;
    let swap = m.bass_swap?;
    if m.kind != TransitionKind::BeatMatched || m.in_delay_ms != 0 || m.in_fade_start_ms != 0
        || m.out_tail.is_some() || m.opening.is_some() || m.in_eq.is_some()
        || m.highs_in.is_some() || m.held_back.is_some() || m.vocal_duck.is_some() || m.out_unsung_from_ms.is_some()
        || m.low_pass.is_some() || m.high_pass.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some()
        || m.out_glide.is_some() || m.out_loop.is_some() || m.in_loop.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.roll.is_some() || m.echo.is_some() || m.reverb.is_some() || m.brake.is_some() || m.mid_dip.is_some() || m.noise.is_some()
        || ride.outgoing || ride.approach.is_some() || ride.db < 2.0 || a.outro_stability < super::MIN_STABILITY
        || !(60.0..=210.0).contains(&a.outro_bpm) {
        return None;
    }
    let head = Levels::intro(b)?;
    if m.out_eq.is_some() || m.in_start_ms > b.silence_start_ms + 1_500 {
        return repeated_build(m, a, b, room, &head);
    }
    if let Some(answer) = after_riff(m, a, b, room, &head) { return Some(answer); }
    if b.intro_stability < super::MIN_STABILITY || !(60.0..=210.0).contains(&b.intro_bpm) { return None; }
    let cue = m.in_start_ms;
    let entry = cue + m.in_song_ms(m.duration_ms as f64).round() as i64;
    if head.db(entry, 10)? > b.lufs - 9.0 || !moves::no_drums(b, cue as f64, entry as f64) { return None; }
    let ending = Ending::of(a, room.out_dur);
    if ending.gap.is_some() { return None; }
    let beat = 60_000.0 / a.outro_bpm;
    let bar = (60_000.0 * bar_beats(b) as f64 / b.intro_bpm).round() as i64;
    let end = ending.music_end as i64;
    let last = a.vocals.last().map_or(0, |v| v.end_ms);
    let stop = ending.stop.unwrap_or_else(|| ending.leave(0.0));
    let at = last_beat(a, stop as i64, beat).max(last).min(end);
    let ring = end - at;
    let drums = b.head.as_ref()?.part(DRUMS);
    let target = b.lufs - if ring >= bar { 6.0 } else { 5.0 };
    let down = b.intro_beats.iter().find(|x| {
        let t = x.at_ms;
        if !x.downbeat || !x.sure || t < entry + bar || t > room.in_dur / 2
            || head.db(t, 10).is_none_or(|db| db < target) || head.db(t - 2_000, 10).is_none_or(|db| db < b.lufs - 8.0) { return false; }
        let i = (t / STEP) as usize;
        drums.get(i.saturating_sub(10)..i + 10).is_some_and(|s| s.iter().filter(|&&d| -0.5 * f32::from(d) >= b.lufs - 12.0).count() >= 3)
    })?.at_ms;
    if super::sings_before(b, (down + bar) as f64) || moves::lead_from(b, cue).is_some_and(|t| t < down + bar) { return None; }
    // The incoming deck runs at r up to the bend and (r + 1) / 2
    // on average through it. The old one reads 1/r of that distance.
    let r = m.tempo_ratio;
    let distance = (down - cue) as f64;
    let meet = ((2.0 * distance - bend.start_ms as f64 * (r - 1.0)) / (1.0 + r)).round() as i64;
    let start = at - (distance / r).round() as i64;
    if start < a.silence_start_ms || meet > room.max_len || meet <= m.duration_ms || meet <= bend.start_ms || meet < 4_000
        || ending.skipped(at as f64) > super::MAX_SKIP_MS as f64 { return None; }
    let mut next = m.clone();
    bend.end_ms = meet;
    next.bend = Some(bend);
    next.out_start_ms = start;
    let remaining = (end - start) as f64 - next.out_heard_ms(meet as f64);
    next.duration_ms = (meet + (remaining.max(0.0) * r) as i64).min(room.max_len);
    next.out_fade_end_ms = next.duration_ms;
    next.in_fade_end_ms = meet / 2;
    let len_ms = (2.0 * beat).round() as i64;
    next.out_fade_start_ms = (meet - len_ms / 2).max(next.duration_ms - 4 * len_ms).min(next.duration_ms - 600);
    next.bass_swap = Some(BassSwap { at_ms: meet - len_ms, len_ms, ..swap });
    next.fader_ride = None;
    next.reason = format!("beat-matched through the quiet opening, the new drums meeting the last beat at {:.1} s", meet as f64 / 1000.0);
    if let Some(key) = m.in_key {
        if !super::in_key(&mut next, key.semitones as i32, b, room.in_dur, MixStyle::Dj) { return None; }
    }
    Some(next)
}

/// A very quiet intro can make a long blend turn down the old groove
/// before the new one can support it. If two recorded swells are a
/// phrase apart, play that phrase into the old bass line's natural stop.
fn repeated_build(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, head: &Levels<'_>) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    let old_hit = swap.at_ms + swap.len_ms;
    if m.in_key.is_some() || m.tempo_ramp_ms != 0 || m.tempo_ramp_beats != 0
        || !(0.98..=1.02).contains(&m.tempo_ratio) || !(118.0..=180.0).contains(&a.outro_bpm)
        || b.intro_stability < super::MIN_STABILITY || bar_beats(a) != 4 || bar_beats(b) != 4
        || !(-55.0..0.0).contains(&b.lufs) || super::sings_after(a, m.out_start_ms as f64) { return None; }
    let phrase = 8.0 * 240_000.0 / a.outro_bpm;
    let hit = phrase.round() as i64;
    let duration = (2.0 * phrase).round() as i64;
    if duration >= old_hit || duration > room.max_len || head.db(m.in_start_ms, 10)? > b.lufs - 12.0 { return None; }

    let leave = m.out_start_ms + m.out_heard_ms(old_hit as f64).round() as i64;
    let bars = a.outro_bars.windows(3).find(|bars| (bars[1].start_ms - leave).abs() <= hit / 2
        && moves::kick(&bars[0]) && bars[1].low_db < -12.0 && bars[2].low_db < -12.0
        && super::arrival::drum_finish(a, bars[1].start_ms) == Some(true))?;
    let start = a.outro_beats.iter().find(|x| x.downbeat && x.sure && (x.at_ms + hit).abs_diff(bars[1].start_ms) <= 35)?.at_ms;
    if start <= m.out_start_ms || start as f64 + (duration as f64 / m.tempo_ratio.min(1.0)) > room.out_dur as f64
        || a.vocals.iter().any(|v| v.end_ms > start) { return None; }

    // The tracker can lose the downbeat in a swell. Require several
    // confirmed downbeats between the two releases on the same grid.
    let span = phrase * m.tempo_ratio;
    let builds = |at| super::arrival::recorded_build(b, at) == Some(true);
    let cue = b.intro_beats.iter().filter(|x| x.downbeat && x.at_ms > m.in_start_ms).find(|x| {
        let end = x.at_ms + span.round() as i64;
        builds(x.at_ms) && b.intro_beats.iter().any(|y| y.downbeat && y.at_ms.abs_diff(end) <= 35 && builds(y.at_ms))
    })?.at_ms;
    let landing = cue + span.round() as i64;
    if landing + 1_000 >= room.in_dur || super::sings_before(b, (landing + 1_000) as f64)
        || b.vocals.iter().any(|v| v.start_ms < landing + 1_000)
        || !moves::no_drums(b, m.in_start_ms as f64, cue as f64)
        || moves::lead_from(b, m.in_start_ms).is_some_and(|t| t < landing)
        || head.db(landing - 4 * STEP, 4)? < head.db(cue - 4 * STEP, 4)?
        || (1..8).filter(|i| {
            let at = cue + (span * f64::from(*i) / 8.0).round() as i64;
            b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(at) <= 35)
        }).count() < 4 { return None; }

    let mut next = m.clone();
    next.out_start_ms = start;
    next.in_start_ms = cue;
    next.duration_ms = duration;
    next.in_fade_end_ms = (phrase * 3.0 / 8.0).round() as i64;
    next.out_fade_start_ms = hit;
    next.out_fade_end_ms = duration;
    let len_ms = (phrase / 32.0).round() as i64;
    next.bass_swap = Some(BassSwap { at_ms: hit - len_ms, len_ms, ..swap });
    next.bend = Some(crate::types::Bend { start_ms: hit, end_ms: duration });
    next.fader_ride = None;
    let window = Window { start_ms: hit - (phrase / 4.0).round() as i64, end_ms: hit };
    let band = Some(BandMove { window, db: -2.0 });
    next.out_eq = Some(DeckEq { low: None, mid: band, high: band });
    next.reason = "beat-matched through the recorded build into the last bass hit".into();
    Some(next)
}

/// If a beat match leaves a whole instrumental phrase behind, the
/// first line can answer that phrase instead of competing with it.
/// Move by complete bars on the old grid. Neither deck changes speed.
fn after_riff(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, head: &Levels<'_>) -> Option<TransitionPlan> {
    let ending = Ending::of(a, room.out_dur);
    let exit = a.exit_ms;
    let beat = 60_000.0 / a.outro_bpm;
    let bar = beat * bar_beats(a) as f64;
    let end = m.out_heard_ms(m.out_fade_end_ms as f64);
    if ending.gap.is_some() || !ending.breakdown || exit <= m.out_start_ms + (end + bar) as i64
        || m.in_key.is_some() || m.out_fade_end_ms != m.duration_ms || m.bend?.end_ms != m.duration_ms
        || !(0.94..=1.06).contains(&m.tempo_ratio) || super::sings_after(a, m.out_start_ms as f64) { return None; }
    let first = b.vocal_start_ms - m.in_start_ms;
    let note = pickup_note(m, b, first)?;
    let word = m.wall_of_in_song(first as f64);
    if word + 2.0 * beat > m.out_fade_start_ms as f64 || !moves::no_drums(b, m.in_start_ms as f64,
        m.in_start_ms as f64 + m.in_song_ms(m.duration_ms as f64)) { return None; }
    let distance = m.out_heard_ms(word);
    let bars = ((exit as f64 - distance - m.out_start_ms as f64) / bar).round();
    let start = m.out_start_ms + (bars * bar).round() as i64;
    let at = start as f64 + distance;
    let fade = start + m.out_heard_ms(m.out_fade_start_ms as f64).round() as i64;
    let tail = Levels::outro(a)?;
    if (at - exit as f64).abs() > beat || start as f64 + end > ending.music_end
        || ending.skipped(at) > super::MAX_SKIP_MS as f64
        || tail.db(exit - 1_000, 5)? < a.lufs - 4.0 || tail.db(fade, 5)? > a.lufs - 6.0 { return None; }
    let mut next = m.clone();
    next.out_start_ms = start;
    let at = word.round() as i64;
    let beat = beat.round() as i64;
    let window = Window { start_ms: 0, end_ms: at };
    next.out_eq = Some(DeckEq {
        low: None, mid: Some(BandMove { window, db: -9.0 }), high: Some(BandMove { window, db: -4.0 }),
    });
    next.bass_swap = Some(BassSwap { at_ms: at, len_ms: 2 * beat, ..m.bass_swap? });
    next.in_fade_end_ms = next.in_fade_end_ms.min(m.wall_of_in_song((note - STEP) as f64).round() as i64);
    next.fader_ride = None;
    let mut ride = lift(&next, b, at, head)?;
    ride.db = ride.db.min(7.0);
    if ride.db < m.fader_ride?.db { return None; }
    next.fader_ride = Some(ride);
    next.reason = "beat-matched, the first line answering the closing riff".into();
    Some(next)
}

/// When the new part is still quiet at the handoff, let it come up
/// for the next phrase. Look all the way through the release for a
/// louder note, including the gain from the moving loudness match.
pub(super) fn lift(m: &TransitionPlan, b: &TrackAnalysis, at: i64, levels: &Levels<'_>) -> Option<FaderRide> {
    let end = m.duration_ms + LIFT_RELEASE_MS;
    if at > m.duration_ms { return None; }
    let song = |t| m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
    // A very quiet recording may still be far below the old band
    // at its usual level. Give it part of the match to release over
    // the first phrase instead of losing it all with the old fader.
    let target = b.lufs + m.in_gain_db.clamp(0.0, 6.0).min((-18.0 - b.lufs).max(0.0));
    let mut until = m.in_delay_ms;
    while until < end && levels.db(song(until), 4)? < target - 4.0 {
        until += STEP;
    }
    let end_ms = until - 700;
    if end_ms < at + 1_000 { return None; }
    let mut db = RIDE_MOST_DB.min((end_ms - at) as f32 / 1_100.0);
    for t in (at - 2 * STEP..at + 2_000).step_by(STEP as usize) {
        db = db.min(target - 1.0 - levels.db(song(t), 4)?);
    }
    let start_ms = (end_ms - (db * 1_400.0) as i64).clamp(at, m.duration_ms);
    let gains = deck_gains(m);
    for t in (m.in_delay_ms..end_ms).step_by(STEP as usize) {
        let base = levels.db(song(t), 1)? + (20.0 * gains((t + STEP) as f64).1.log10()) as f32;
        // Reserve 8 dB for the crest of a short block.
        let held = ((end_ms - t) as f32 / (end_ms - start_ms) as f32).min(1.0);
        db = db.min((-8.0 - base) / held);
    }
    (db >= 0.5).then_some(FaderRide { db, window: Window { start_ms, end_ms }, outgoing: false, approach: None })
}


/// A soft instrumental note can be the pickup to the first sung
/// phrase. Opening the fader on the old beat still buries both when
/// the recording leaves a little silence ahead of the note.
fn pickup_note(m: &TransitionPlan, b: &TrackAnalysis, word: i64) -> Option<i64> {
    let cue = m.in_start_ms;
    if !(800..=6_000).contains(&word) || b.vocal_end_ms <= b.vocal_start_ms
        || cue > b.silence_start_ms + 1_500 || !moves::no_drums(b, cue as f64, (b.vocal_start_ms + 1_000) as f64) { return None; }
    let head = Levels::intro(b)?;
    let note = attack_after(b, cue, word - STEP)?;
    if note < 2 * STEP || head.db(cue, 3)? > b.lufs - 14.0 || head.db(b.vocal_start_ms, 5)? > b.lufs - 6.0 { return None; }
    // Require an accompaniment before the word and a measured voice
    // near the timestamp. A lyric marker alone can be early or late.
    let edge = b.head.as_ref()?;
    let i = usize::try_from((cue + note).div_euclid(STEP)).ok()?;
    let j = usize::try_from((b.vocal_start_ms + STEP / 2).div_euclid(STEP)).ok()?;
    if !edge.part(BAND).get(i..j)?.iter().any(|&v| -0.5 * f32::from(v) > b.lufs - 16.0)
        || moves::lead_from(b, cue)?.abs_diff(b.vocal_start_ms) > 2 * STEP as u64 { return None; }
    Some(note)
}

/// Find the last sustained music, including the end of a phrase the
/// earlier cut would have missed. A weak late noise isn't an ending.
fn last_note(a: &TrackAnalysis, room: Room, planned: i64, beat: i64) -> Option<i64> {
    let edge = a.tail.as_ref()?;
    let last = edge.levels.windows(2).rposition(|w| -0.5 * f32::from(w[0].max(w[1])) >= a.lufs - 8.0)?;
    let end = a.duration_ms - (edge.levels.len() - last - 2) as i64 * STEP;
    let music = a.silence_end_ms.min(room.out_dur);
    let at = if a.stop_ms > 0 && a.stop_ms.abs_diff(end) <= (2 * beat) as u64 { a.stop_ms } else { end }.min(music);
    // The limit is on music skipped, not on how much of a coda
    // can be restored. Never reach across a hidden-track gap.
    let ending = Ending::of(a, room.out_dur);
    if at < planned - 4 * beat || at <= a.silence_start_ms || ending.skipped(at as f64) > super::MAX_SKIP_MS as f64
        || ending.gap.is_some_and(|(_, to)| (planned as f64) < to && at as f64 >= to) { return None; }
    let sung = a.vocals.last().map_or(a.vocal_end_ms, |v| v.end_ms.max(a.vocal_end_ms));
    if sung > at && (sung > at + beat || music > at + STEP) { return None; }
    Some(at)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Release {
    Accent,
    Drums,
    Sustain,
}

/// A held tone or a wash of noise needs a longer release than a
/// final hit. Listen through the last four beats, including the
/// separated voice so an unmarked shout keeps its attack.
fn release(a: &TrackAnalysis, last: i64, beat: i64, incoming_beat: i64) -> Option<Release> {
    use super::ear::{BASS, VOICE};

    let tail = a.tail.as_ref()?;
    let n = (4 * beat + STEP / 2) / STEP;
    let relative = |data: &[u8]| Levels::ending(a, data).db(last - n * STEP, n).map(|p| p - a.lufs);
    if a.vocal_end_ms > last - 4 * beat || relative(tail.part(VOICE))? > -moves::LEAD_UNDER_DB {
        return Some(Release::Accent);
    }
    let drums = relative(tail.part(DRUMS))?;
    if drums < -8.0 && relative(tail.part(BASS))? < -8.0 && relative(&tail.mids)? > -8.0 && relative(&tail.highs)? > -20.0 {
        return Some(Release::Sustain);
    }
    // The guitar answers half a beat after the stop. Cutting the
    // send a beat early should leave at most two beats to that note.
    if last == a.stop_ms && beat + incoming_beat / 2 <= 2 * incoming_beat && drums > -5.0
        && relative(&tail.levels)? > 0.0 && super::has_pulse(a, last - 4 * beat, last) {
        return Some(Release::Drums);
    }
    Some(Release::Accent)
}

pub(super) fn into_verse(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) -> Option<TransitionPlan> {
    if m.kind != TransitionKind::ReverbWash || m.bass_swap.is_none() || m.fader_ride.is_some() || m.opening.is_some()
        || m.reverb.is_some_and(|r| r.freeze_ms != 0 || r.fill_break) || m.low_pass.is_some()
        || m.out_eq.is_some() || m.in_eq.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some()
        || m.tempo_ratio != 1.0 || m.held_back.is_some() || m.out_unsung_from_ms.is_some()
        || !(300..=900).contains(&beat) || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return None; }
    let word = b.vocal_start_ms - m.in_start_ms;
    let note = pickup_note(m, b, word)?;
    let planned = m.out_start_ms + m.out_fade_end_ms;
    let last = last_note(a, room, planned, beat)?;
    let step = (super::bar_ms(b) / bar_beats(b) as f64).round().clamp(300.0, 750.0) as i64;
    let release = release(a, last, beat, step).unwrap_or(Release::Accent);
    let held = release == Release::Sustain;
    let gap = if !held && a.stop_ms == last { step / 2 } else { 0 };
    let at = (beat * if held { 8 } else { bar_beats(a) }).max(note - gap);
    let delay = at + gap - note;
    let start = last - at;
    if start < a.silence_start_ms || start < m.out_start_ms - 4 * beat { return None; }
    let mut end = (at + beat / 2).min(a.silence_end_ms.min(room.out_dur) - start).min(delay + word);
    let mut room_fx = Reverb {
        send: Window { start_ms: (at - 4 * beat).max(0), end_ms: at },
        decay_s: 10.0, low_cut_hz: 230.0, wet_db: 0.0, freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    };
    let mut next = m.clone();
    next.out_start_ms = start;
    next.in_delay_ms = delay;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = delay + note - STEP;
    next.fade_curve = crate::types::FadeCurve::EqualPower;
    next.high_pass = None;
    let ease = |start_ms, db| Some(BandMove { window: Window { start_ms, end_ms: at }, db });
    let mut eq = DeckEq { low: ease((at - 3 * beat).max(0), -4.5), mid: None, high: ease(0, -3.0) };
    let mut swap = BassSwap { at_ms: at - beat, len_ms: beat, cut_hz: super::BASS_CUT_HZ };
    match release {
        Release::Accent => {
            next.out_fade_start_ms = end - if a.vocal_end_ms > last - beat { beat / 2 } else { beat };
            next.low_pass = Some(low_pass(room_fx.send.start_ms, at, super::SWEEP_TO_HZ_SOFT));
        }
        Release::Drums => {
            // Let the last hit speak directly. Repeating it in the room
            // puts a second snare over the first note on the new deck.
            room_fx.send.end_ms -= beat;
            room_fx.wet_db = -4.0;
            room_fx.decay_s = 9.0;
            next.out_fade_start_ms = (end - 3 * beat).max(0);
            next.low_pass = Some(low_pass(room_fx.send.start_ms, at, 3_600.0));
            eq.low = ease(room_fx.send.start_ms, -3.0);
            eq.mid = ease((at - 3 * beat).max(0), -3.0);
        }
        Release::Sustain => {
            room_fx.send = Window { start_ms: 0, end_ms: at - 2 * beat };
            room_fx.wet_db = -5.0;
            room_fx.decay_s = 9.0;
            end = at;
            next.out_fade_start_ms = 0;
            next.low_pass = Some(low_pass(0, at, 1_400.0));
            eq.low = ease(0, -4.0);
            eq.mid = ease(0, -5.0);
            swap.at_ms = at - 3 * beat;
            swap.len_ms = 2 * beat;
        }
    }
    next.out_fade_end_ms = end;
    next.bass_swap = Some(swap);
    next.reverb = Some(room_fx);
    next.out_eq = Some(eq);
    next.duration_ms = moves::ring_end(room_fx).max(delay + word + 3 * step);
    if next.duration_ms > room.max_len || next.duration_ms - delay > (room.in_dur - m.in_start_ms) / 2 { return None; }
    let head = Levels::intro(b)?;
    let mut ride = lift(&next, b, delay + word, &head)?;
    ride.db = ride.db.min(7.0);
    // Let go across the following phrase, even if the rest of the
    // opening stays quiet. An earlier return only reduces gain.
    ride.window.start_ms = ride.window.start_ms.min(delay + word + 3 * step);
    ride.window.end_ms = ride.window.end_ms.min(ride.window.start_ms + (ride.db * 1_400.0) as i64);
    if ride.db < 2.0 { return None; }
    next.fader_ride = Some(ride);
    let prefix = m.reason.find(" (").unwrap_or(m.reason.len());
    next.reason.replace_range(..prefix, "the final accent ringing into a quiet first line");
    Some(next)
}

/// A pickup played from its first note needs a different clock than
/// a hit. Decide how much of the opening should have played by the
/// last audible note of the old song, keeping that note in place.
struct Opening<'a> {
    m: &'a TransitionPlan,
    a: &'a TrackAnalysis,
    b: &'a TrackAnalysis,
    head: Levels<'a>,
    beat: i64,
    bar: i64,
    rest: i64,
    word: i64,
    limit: i64,
}

impl Opening<'_> {
    /// Two melodies can fight even when the predicted level is even.
    /// Give an audible figure a short pickup against the last line. A drum
    /// outro can carry it longer. After a stop, let a sharp attack
    /// answer the last syllable rather than playing over it.
    fn lead_in(&self) -> Option<i64> {
        let Self { m, a, b, bar, beat, rest, .. } = *self;
        let end = m.out_start_ms + m.out_fade_end_ms - rest;
        let line = a.vocal_end_ms > end - 2 * bar;
        let first = attack_after(b, m.in_start_ms, 2 * bar)?;
        let singing = moves::sings_over(a, a.tail.as_ref(), true, (end - beat / 2) as f64, moves::LEAD_UNDER_DB) == Some(true);
        if line && singing && rest >= 2 * beat && first >= 2 * beat && self.head.db(m.in_start_ms, 3)? < b.lufs - 20.0
            && self.head.db(m.in_start_ms + first, 4)? >= b.lufs - 7.0 {
            return Some(first);
        }
        let band_up = |levels: &[u8], floor| levels.iter().filter(|&&v| -0.5 * f32::from(v) > floor).count() * 2 > levels.len();
        let from = usize::try_from(m.in_start_ms / STEP).ok()?;
        if first > beat || !band_up(b.head.as_ref()?.part(BAND).get(from..from + 10)?, b.lufs - 15.0) { return None; }
        let band = a.tail.as_ref()?.part(BAND);
        let start = (a.duration_ms - band.len() as i64 * STEP).max(0);
        let i = usize::try_from((end - start).div_euclid(STEP)).ok()?;
        let riff = band_up(band.get(i.checked_sub(5)?..i)?, a.lufs - 12.0);
        let present = end - m.out_start_ms - m.in_delay_ms;
        (line || riff).then_some(present.max(bar) + bar)
    }

    fn place(&self, run: i64) -> Option<TransitionPlan> {
        let Self { m, a, b, beat, bar, rest, limit, word, .. } = *self;
        let end = m.out_fade_end_ms;
        let fade = end - m.in_delay_ms;
        let overlap = run + rest;
        if run < 2 * beat || overlap > limit || overlap < fade { return None; }
        let cue = m.in_start_ms;
        if overlap > fade && overlap + beat > word || !moves::no_drums(b, cue as f64, (cue + run) as f64) { return None; }

        let mut next = m.clone();
        let extra = (overlap - end).max(0);
        next.out_start_ms -= extra;
        next.duration_ms += extra;
        next.out_fade_end_ms += extra;
        let at = next.out_fade_end_ms - rest;
        let delay = at - run;
        next.in_delay_ms = delay;
        next.in_fade_start_ms = delay;
        next.in_fade_end_ms = delay + (run / 2).clamp(800, 2 * bar).min(run);
        if run > 6 * bar { next.in_fade_end_ms = delay + run / 2; }
        let last = a.vocal_end_ms - next.out_start_ms;
        next.out_fade_start_ms = (at - fade.max(run.min(3 * bar))).max(0)
            .max((last - 2 * bar).min(m.out_fade_start_ms + extra));
        let up = at - beat / 3;
        let len_ms = (2 * beat).min(up - delay);
        next.bass_swap = Some(BassSwap { at_ms: up - len_ms, len_ms, ..m.bass_swap? });
        if next.duration_ms > limit { return None; }

        // Bring a voice up before its first consonant. A couple of
        // bars of the old bass can support it, a whole phrase masks it.
        if word < run {
            let start = delay + word;
            if rest > 0 || word < 2 * beat || last > delay || m.in_fade_end_ms <= start || self.head.db(cue + word, 5)? >= b.lufs - 6.0
                || m.out_eq.is_some() || m.in_eq.is_some() {
                return None;
            }
            next.in_fade_end_ms = next.in_fade_end_ms.min(start - STEP);
            let stop = (start + 2 * bar).min(next.out_fade_end_ms);
            if a.silence_end_ms - (next.out_start_ms + stop) > super::MAX_SKIP_MS { return None; }
            next.out_fade_end_ms = stop;
            let width = beat.min(stop - start);
            next.bass_swap = Some(BassSwap { at_ms: (start + beat / 2).min(stop - width), len_ms: width, ..m.bass_swap? });
            let band = |db| Some(BandMove { db, window: Window { start_ms: delay, end_ms: (start + beat).min(stop) } });
            next.out_eq = Some(DeckEq { low: None, mid: band(-9.0), high: band(-3.0) });
        }
        next.fader_ride = lift(&next, b, at.min(next.out_fade_end_ms), &self.head);
        Some(next)
    }

    /// The phrase search chooses an outgoing bar before it knows how
    /// far a quiet pickup can reach. If the band keeps playing, try
    /// its real stop too. Move the whole overlap so both faders and
    /// the first note stay on the same incoming clock.
    fn later_stop(&self, room: Room, incoming_beat: i64) -> Option<i64> {
        let Self { m, a, beat, bar, rest, .. } = *self;
        let exit = m.out_start_ms + m.out_fade_end_ms;
        let ending = Ending::of(a, room.out_dur);
        let stop = ending.stop? as i64;
        let extra = stop - exit;
        if rest != 0 || !(beat..=super::MAX_SKIP_MS).contains(&extra) || ending.gap.is_some()
            || a.vocal_end_ms > exit - bar || a.vocals.last().is_some_and(|v| v.end_ms > exit - bar)
            || m.out_fade_end_ms != m.duration_ms || m.out_loop.is_some() || m.in_loop.is_some()
            || m.bend.is_some() || !m.out_rates.is_empty() || !m.in_rates.is_empty() { return None; }
        // An unmetered wash can mask the first notes all over again.
        // Leave it on the earlier release chosen by the phrase search.
        if release(a, stop, beat, incoming_beat)? == Release::Sustain { return None; }
        let tail = Levels::outro(a)?;
        // A late tap or a quiet reverb tail isn't a continuation.
        for t in (exit..stop).step_by(beat as usize) {
            if tail.db(t.min(stop - 2 * STEP), 2)? < a.lufs - 9.0 { return None; }
        }
        Some(extra)
    }

    fn ring(&self, next: &mut TransitionPlan, at: i64) -> Option<()> {
        let (bar, beat) = (self.bar, self.beat);
        let last = self.a.vocal_end_ms - next.out_start_ms;
        let end_ms = if last < at - 2 * beat { at - beat } else { at };
        let send = Window { start_ms: (end_ms - 4 * beat).max(0), end_ms };
        let r = Reverb {
            send, decay_s: 7.0, wet_db: -6.0, low_cut_hz: 280.0, freeze_ms: 0,
            fill_break: false, phrase_db: None, landing_db: None,
        };
        let length = moves::ring_end(r);
        if end_ms <= 0 || length > self.limit { return None; }
        next.reverb = Some(r);
        next.lengthen(length);
        next.low_pass = Some(low_pass((at - 2 * bar).max(0), next.out_fade_end_ms, 2_100.0));
        soften(next);
        next.fader_ride = None;
        next.fader_ride = lift(next, self.b, at, &self.head);
        Some(())
    }
}

/// Only a quiet start hands the bass over after the old fader
/// starts down. Compare the nearest downbeats where the new
/// arrangement has enough sound to carry the handoff.
pub(super) fn under_ending(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) -> Option<TransitionPlan> {
    let end = m.out_fade_end_ms;
    let fade = end - m.in_delay_ms;
    if m.bass_swap?.at_ms <= m.out_fade_start_ms || m.in_delay_ms != m.out_fade_start_ms || m.in_delay_ms != m.in_fade_start_ms
        || m.reverb.is_some() || m.low_pass.is_some() || m.opening.is_some() || m.fader_ride.is_some() || m.out_tail.is_some()
        || m.in_fade_end_ms <= m.in_delay_ms + beat || !(300..=900).contains(&beat)
        || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return None; }
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let exit = m.out_start_ms + end;
    let mut rest = 0;
    while rest < 5_000 && tail.db(exit - rest - STEP, 1)? < a.lufs - 12.0 { rest += STEP; }
    let bar = (bar_beats(a) * beat).clamp(1_500, 2_600);
    let cue = m.in_start_ms;
    let word = moves::lead_from(b, cue).into_iter()
        .chain((b.vocal_end_ms > 0).then_some(b.vocal_start_ms)).min().unwrap_or(room.in_dur) - cue;
    let limit = room.max_len.min((room.in_dur - cue) / 2).min(exit - a.silence_start_ms);
    let mut rise = 0;
    while rise < (limit - rest).min(30_000) && head.db(cue + rise, 4)? < b.lufs - 9.0 { rise += STEP; }
    // An unusually long intro can still be quiet at the search limit.
    // Keep its first phrase intact. A search boundary isn't a cue.
    let found = rise < (limit - rest).min(30_000);
    let strong = found && head.db(cue + rise + 3 * STEP, 4)? >= b.lufs.max(-18.0) - 5.0;
    // A gain ride can conceal a hole in the last bar and still leave
    // the first full note exposed just beyond it. Include that attack
    // on the incoming clock, even if it is past the end of the fade.
    let assess = |p: &TransitionPlan| {
        let at = p.out_fade_end_ms - rest;
        let mut d = descent(p, a, b, at)?;
        let attack = p.in_delay_ms + rise;
        if found && !(at - 4_000..=at + 1_000).contains(&attack) {
            let entry = descent(p, a, b, attack)?;
            d.rise = d.rise.max(entry.rise);
            d.peak = d.peak.max(entry.peak);
        }
        Some(d)
    };
    let before = assess(m)?;
    if word >= fade - rest && before.fall < 4.5 && before.step < 4.5 { return None; }
    // A longer pickup can carry more of the loudness match. Allow
    // that glide toward the new song's level, plus 1 dB of headroom.
    let gain = f64::from((-m.in_gain_db).max(0.0));
    let peak = before.peak + (f64::from(b.lufs) - before.peak).clamp(0.0, gain) + 1.0;
    let opening = Opening { m, a, b, head, beat, bar, rest, word, limit };
    let next_bar = (super::bar_ms(b) as i64).clamp(1_200, 3_000);
    let downbeat = |target: i64| b.intro_beats.iter().filter(|x| x.sure && x.downbeat)
        .map(|x| x.at_ms - cue).filter(|&t| t.abs_diff(target) <= next_bar as u64)
        .min_by_key(|&t| t.abs_diff(target));
    let min = fade - rest;
    let first = downbeat(rise + beat);
    let lead_in = opening.lead_in().map(|run| run.max(min));
    let later = (found && !strong && rise > min + bar && lead_in.is_none() && word >= rise + 2 * next_bar)
        .then(|| opening.later_stop(room, next_bar / bar_beats(b).max(1))).flatten();
    // If the rise falls between downbeats, let the last accent
    // answer a measured beat of the build instead of a time offset.
    let anchor = |target: i64| later.and_then(|_| b.intro_beats.iter().filter(|x| x.sure)
        .map(|x| x.at_ms - cue).filter(|&t| t >= rise && t.abs_diff(target) <= beat as u64)
        .min_by_key(|&t| t.abs_diff(target))).unwrap_or(min);
    let moves = [
        min, first.unwrap_or(rise + beat), downbeat(rise + next_bar).unwrap_or(rise + next_bar),
        rise + 2 * beat, if first.is_none() { rise + 2 * next_bar } else { min },
        lead_in.unwrap_or(min), anchor(rise + beat), anchor(rise + next_bar + beat),
    ];
    let cost = |d: &Descent| d.fall + d.step + 0.5 * (d.rise + (d.rise - before.rise).max(0.0));
    let mut best = cost(&before) - 1.0;
    let mut chosen = None;
    for (i, &run) in moves.iter().enumerate() {
        if moves[..i].contains(&run) || i > 0 && (!found || rise < beat || run < min || run > rise + 2 * next_bar) { continue; }
        if lead_in.is_some_and(|max| run > max) { continue; }
        // Give a strong opening figure the floor on its first beat.
        // Only a soft, unmetered onset can need another full bar.
        if run > min && strong && run > rise + 2 * beat { continue; }
        let Some(mut next) = opening.place(run) else { continue };
        let at = next.out_fade_end_ms - rest;
        if lead_in == Some(run) && run >= 2 * bar && word >= run {
            next.in_fade_end_ms = at - beat;
        }
        // The level within a word can change faster than a fader.
        // Accept an exposed syllable only when the singer gains
        // at least 3 dB of space without creating a louder accent.
        if word < run {
            let mask = masked(m, a, b, word)?;
            let gain = mask - masked(&next, a, b, word)?;
            let after = assess(&next)?;
            let peak = before.peak.max(f64::from(a.lufs.max(b.lufs)));
            if mask >= 3.0 && gain >= 3.0 && cost(&after) < cost(&before) + gain.min(6.0)
                && after.fall <= before.fall + 0.5 && after.peak <= peak + 1.5
                && after.rise.max(after.step) <= before.rise.max(before.step).max(3.0) + 1.5 {
                chosen = Some(next);
            }
            break;
        }
        let mut consider = |mut plan: TransitionPlan, restored: i64| {
            let wet = plan.reverb.is_some();
            let Some(mut after) = assess(&plan) else { return };
            let peak = if restored > 0 {
                // A loud last bar may lie outside the original fade.
                // Keep its recorded level, allowing no more than the
                // same 1 dB margin over the unattenuated ending.
                let Some(level) = tail.db(a.stop_ms - 5 * STEP, 5) else { return };
                peak.max(f64::from(level) + 1.0)
            } else { peak };
            if after.peak > peak && plan.fader_ride.take().is_some() {
                let Some(revised) = assess(&plan) else { return };
                after = revised;
            }
            let covered = (run - min.max(rise + beat)).max(0) as f64 / next_bar as f64;
            // Trading away a full bar that still carries the band is
            // worth avoiding, but never at the expense of a new spike.
            let kept = (restored as f64 / bar as f64).min(2.0);
            let score = cost(&after) + covered - kept + if wet { 0.6 } else { 0.0 };
            if score < best && after.step <= before.step + 1.0 && after.rise <= before.rise.max(3.0) + 1.5
                && after.peak <= peak {
                best = score;
                chosen = Some(plan);
            }
        };
        if let Some(extra) = later.filter(|_| run > min) {
            let mut full = next.clone();
            full.out_start_ms += extra;
            consider(full, extra);
        }
        consider(next.clone(), 0);
        if rise >= 2 * beat && opening.ring(&mut next, at).is_some() {
            consider(next, 0);
        }
    }
    let mut next = chosen?;
    if next.out_start_ms + next.out_fade_end_ms > exit {
        next.reason = format!("quiet opening under the last phrase, meeting the recorded stop after {:.1} s", (next.out_fade_end_ms - next.in_delay_ms) as f64 / 1000.0);
    } else {
        next.reason += ", bringing up the quiet opening under the last phrase";
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AutoMixSettings, BarProfile, Beat, Bend};

    #[test]
    fn let_the_recorded_roll_finish_before_the_quiet_intro_takes_over() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Default::default() };
        tail.parts[DRUMS * n + 194..DRUMS * n + 200].fill(22);
        let a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, outro_bpm: 120.0, outro_stability: 1.0, tail: Some(tail),
            outro_beats: vec![Beat { at_ms: 24_000, downbeat: true, sure: true }],
            outro_bars: [38_000, 40_000, 42_000].map(|start_ms| BarProfile {
                start_ms, pulse: 1.0, low_db: if start_ms < 40_000 { 0.0 } else { -20.0 }, ..Default::default()
            }).to_vec(), ..Default::default()
        };
        let mut head = Edge { levels: vec![60; n], highs: vec![90; n], parts: vec![160; 4 * n], ..Default::default() };
        for down in [120, 200] { head.highs[down - 4..down].fill(54); }
        let mut b = TrackAnalysis {
            duration_ms: 120_000, lufs: -12.0, intro_stability: 1.0, intro_bpm: 120.0, head: Some(head),
            intro_beats: (12..=20).map(|i| Beat { at_ms: i * 2_000, downbeat: true, sure: i > 12 && i < 20 }).collect(),
            ..Default::default()
        };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 4_000, 4_000, 40_000, String::new());
        m.bass_swap = Some(BassSwap { at_ms: 34_000, len_ms: 2_000, cut_hz: 180.0 });
        m.bend = Some(Bend { start_ms: 24_000, end_ms: 40_000 });
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, window: Window { start_ms: 36_000, end_ms: 40_000 }, db: 4.0,
        });
        let mut room = Room::new(Some(&a), Some(&b), 180_000, 120_000, &AutoMixSettings::default());
        room.max_len = 40_000;
        let next = through_build(&m, &a, &b, room).unwrap();
        assert_eq!((next.out_start_ms, next.in_start_ms), (24_000, 24_000));
        assert_eq!(next.out_fade_start_ms, 16_000);
        assert!(next.fader_ride.is_none());
        b.vocal_start_ms = 8_000;
        b.vocal_end_ms = 16_000;
        assert!(through_build(&m, &a, &b, room).is_none(), "never skip a verse");
        b.vocal_end_ms = 0;
        b.intro_beats.retain(|x| !x.sure);
        assert!(through_build(&m, &a, &b, room).is_none(), "unconfirmed grid");
    }
}
