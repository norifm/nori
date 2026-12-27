//! Across a large tempo gap the phrases can still meet. Four bars at
//! the new tempo fit three or six at the old one. Let the old groove
//! carry the pickup, then give the new kick the downbeat to itself.

use super::*;
use crate::types::{BandMove, HeldBack};

const STEP: i64 = Edge::LEVEL_MS;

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
