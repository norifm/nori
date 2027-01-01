//! Let each singer finish or start, and what it costs where one cannot.
use super::*;

/// A last word can be timed to its attack while the singer holds the
/// vowel for another bar. Follow a continuous lead into a clear rest.
/// A later backing vocal or an instrumental leaking into the voice
/// channel all the way through the outro is not a release.
pub(super) fn held_word(a: &TrackAnalysis) -> Option<i64> {
    const STEP: i64 = crate::types::Edge::LEVEL_MS;
    let last = a.vocals.last()?.end_ms;
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    if last != a.vocal_end_ms || last < start + STEP || a.lufs <= -60.0 {
        return None;
    }
    let i = ((last - start) / STEP) as usize - 1;
    let note = voice.get(i..)?;
    let n = note.iter().take_while(|&&v| -0.5 * f32::from(v) >= a.lufs - 12.0).count();
    let end = start + (i + n) as i64 * STEP;
    let rest = note.get(n..n + 2)?;
    (end - last >= 3 * STEP && (end - last) as f64 <= 1.5 * bar_ms(a) && end <= a.silence_end_ms + STEP
        && rest.iter().all(|&v| -0.5 * f32::from(v) < a.lufs - 13.0)).then_some(end.min(a.silence_end_ms))
}

/// Reserve a little room for the line after a matched drum exit. The
/// outgoing tempo glide plays alone and costs no overlap. Do this before
/// the pitch check so a longer tail cannot put a retune under a word.
pub(super) fn finish_line(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if p.out_loop.is_some() || a.vocal_end_ms <= p.out_start_ms || (a.stop_ms > 0 && a.vocals.is_empty() && !sung_ending(a)) {
        return;
    }
    let mut limit = room.slows.unwrap_or(room.out_dur as f64).min(a.silence_end_ms as f64);
    if a.gap_ms > p.out_start_ms {
        limit = limit.min(a.gap_ms as f64);
    }
    let until = |last: i64| {
        let release = ((last + MIN_FADE_MS) as f64).min(limit);
        let end = p.wall_of_out_heard(release - p.out_start_ms as f64).round() as i64;
        end.min(p.in_delay_ms + room.max_len)
    };
    // Short releases can be protected with the faders. Moving a
    // phrase for less than half a bar can break the incoming pickup.
    let held = held_word(a).filter(|&t| (t - a.vocal_end_ms) as f64 >= 0.5 * bar_ms(a));
    let to = held.map(until).filter(|&t| {
        t - p.out_fade_end_ms <= 2 * bar_ms(a) as i64 && !sings_before(b, p.in_start_ms as f64 + p.in_song_ms(t as f64))
    }).unwrap_or_else(|| until(vocal_release(a)));
    if to > p.out_fade_end_ms && to - p.out_fade_end_ms <= 2 * bar_ms(a) as i64
        && (b.vocals.is_empty() || !sings_before(b, p.in_start_ms as f64 + p.in_song_ms(to as f64)))
    {
        p.lengthen(to);
        p.out_fade_end_ms = to;
    }
}

/// A sine-squared fade is already 17 dB down a quarter of the way
/// from its quiet end. Keep the line in the loud part of the curve,
/// using the finished deck clocks without moving the bass exchange.
pub(super) fn voice_faders(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) {
    let end = p.out_fade_end_ms;
    let last = p.wall_of_out_heard((vocal_release(a) - p.out_start_ms) as f64).round() as i64;
    let first = if b.vocal_end_ms > 0 {
        let pickup = (b.vocal_start_ms - p.in_start_ms) as f64;
        (p.wall_of_in_song(pickup).round() as i64).max(p.in_delay_ms)
    } else {
        p.duration_ms
    };

    // At the file boundary the short blend has already stretched the crossing to
    // catch the final note. A rough release there must not turn its long
    // equal-power crossing into two open decks and a last-instant cut.
    let full_crossing = s.style == MixStyle::ShortBlend && (p.reverb.is_some() || p.in_low_pass.is_some())
        && a.duration_ms > 0 && p.out_start_ms + end >= a.duration_ms - 1;
    let measured = !a.vocals.is_empty() || (!full_crossing && !a.outro_bars.is_empty() && (a.stop_ms <= 0 || sung_ending(a)));
    if measured && last > 0 && last <= end + MIN_FADE_MS && (last <= first || (p.kind.beat_matched() && b.vocals.is_empty())) {
        // Keep at least two thirds of the fade after the word. At a
        // sung stop allow for the voice ringing past the last hit.
        let stop = a.stop_ms > 0 && (a.stop_ms - a.vocal_end_ms).abs() <= MIN_FADE_MS && end - last <= 2 * MIN_FADE_MS;
        let hold = if stop { end - MIN_FADE_MS } else { (last - (end - last) / 2).min(end - MIN_FADE_MS) };
        if hold > p.out_fade_start_ms {
            p.out_fade_start_ms = hold;
            // Where both faders now stay up, give the singer space
            // in the incoming midrange while its drums keep playing.
            let beat = (bar_ms(a) / bar_beats(a) as f64).round() as i64;
            if s.filter_effects && p.vocal_duck.is_none() && first >= last && hold - p.in_fade_end_ms >= beat {
                p.vocal_duck = Some(VocalDuck { until_ms: hold, release_ms: beat.min(hold), db: -6.0, hz: VOCAL_DUCK_HZ });
            }
            if let Some(lp) = &mut p.low_pass {
                lp.start_ms = lp.start_ms.max(hold);
                lp.end_ms = lp.end_ms.max(end);
            }
            // Leave room for the incoming kick without filtering the
            // entire voice out of the departing record.
            if let Some(hp) = p.high_pass.as_mut().filter(|hp| hp.start_ms < hold) {
                hp.to_hz = hp.to_hz.min(300.0);
            }
        }
    }

    let from = p.in_heard_ms();
    if first < last || first < from || first >= p.duration_ms || (b.vocals.is_empty() && b.intro_bars.is_empty()) {
        return;
    }
    // Under a song at full level a DJ's next one comes up over bars all the same: at its first word at once, it pops in.
    let slow = if s.style == MixStyle::Dj && p.kind.beat_matched() { (from + (DJ_RISE_LEAST * bar_ms(a)) as i64).min(p.out_fade_start_ms) } else { 0 };
    let up = first.max(from + MIN_FADE_MS).max(slow);
    p.in_fade_end_ms = p.in_fade_end_ms.min(up);
    if let Some(hp) = p.in_high_pass.as_mut().filter(|hp| hp.end_ms > up) {
        hp.start_ms = hp.start_ms.min((from + up) / 2);
        hp.end_ms = up;
    }
    if let Some(duck) = &mut p.vocal_duck {
        duck.until_ms = duck.until_ms.min(first);
        duck.release_ms = duck.release_ms.min(duck.until_ms);
    }
}

/// Short words at a drum exit or during a fade can occupy less than
/// half a bar on both decks. Keep the two measured endpoints in play.
pub(super) fn sung_ending(a: &TrackAnalysis) -> bool {
    if a.vocal_end_ms <= 0 || a.outro_bars.is_empty() {
        return false;
    }
    let bar = bar_ms(a);
    let beats = bar_beats(a);
    let near = |t: i64, bars: i64| t > 0 && (t - a.vocal_end_ms).abs() <= bars * bar as i64;
    // A synth attack can trip the endpoint detector at the drop.
    // Require a beat's worth of voice in a closing bar. During a fade
    // the last syllable can trail into a much quieter bar.
    let at = a.vocal_end_ms as f64 - bar / beats as f64;
    let voice = |t| moves::bar_at(&a.outro_bars, t).map_or(0.0, |b| b.voice * beats as f32);
    if a.stop_ms > 0 {
        near(a.stop_ms, 3) && (voice(at) >= 1.0 || moves::lead_voice(&a.outro_bars, at - bar))
    } else {
        (near(a.exit_ms, 2) || near(a.mixramp_end_ms, 3)) && voice(at) + voice(at - bar) >= 1.0
    }
}

/// What a move costs for the singing of `a` it cuts off and the two singers it plays at once.
pub(super) fn sung_cost(p: &TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, style: MixStyle) -> f64 {
    let Some(a) = a else { return 0.0 };
    let cut = sung_cut_s(p, a, style);
    // The last measured bar can include a ringing note. Losing more than that
    // risks losing a whole line, even under a clean beat match.
    let line = (a.vocal_end_ms as f64 - (p.out_start_ms as f64 + p.out_held_ms()) - bar_ms(a)).max(0.0) / 1000.0;
    let overlap = b.map_or(0.0, |b| moves::lead_overlap(p, a, b));
    let words = b.map_or(0.0, |b| word_cost(a, b, p, cut, overlap, style) + opening_cost(p, b, style));
    SUNG_FADE_COST * cut + BOTH_SUNG_COST * (overlap + line) + words
}

/// Losing a beat of confirmed words costs the advantage of matching beats over
/// a plain fade. Use the same price when comparing two finished beat matches.
pub(super) fn word_cost(a: &TrackAnalysis, b: &TrackAnalysis, p: &TransitionPlan, cut: f64, overlap: f64, style: MixStyle) -> f64 {
    // A window can avoid overlap by fading out before the last line
    // even starts. Charge for the missing line as well as a collision.
    let ending = sung_ending(a);
    let lost = if !a.vocals.is_empty() { cut } else if ending { cut * 0.5 } else { 0.0 };
    let beat = bar_ms(a) / bar_beats(a) as f64 / 1_000.0;
    let clash = if !a.vocals.is_empty() && !b.vocals.is_empty() {
        // A slow beat can cover several syllables. Allow a short handoff
        // at the end of the file, but prefer a clean fade to a longer clash.
        if overlap > MIN_FADE_MS as f64 / 1_000.0 { overlap.max(beat) } else { overlap }
    } else if ending || !a.vocals.is_empty() || !b.vocals.is_empty() {
        overlap * 0.5
    } else {
        0.0
    };
    // A DJ may cue a song at its hit past soft singing, for a price ([`opening_cost`]).
    let skipped = if b.vocals.is_empty() || style == MixStyle::Dj { 0.0 } else { (p.in_start_ms - b.vocal_start_ms).max(0) as f64 / 1000.0 };
    // Even part of a word is audible. Allow only the timing tolerance of a transient.
    let lost = if lost > 0.05 { lost.max(beat) } else { lost };
    (LOCKED_WORTH - moves::FADE_WORTH) * (lost + clash + skipped) / beat
}

/// What it costs a DJ's mix that the next song's first lines are never heard. A soft opening may go for the beat that
/// follows it, as long as it is no verse of its own. Lines over the beat are the song.
pub(super) fn opening_cost(p: &TransitionPlan, b: &TrackAnalysis, style: MixStyle) -> f64 {
    if style != MixStyle::Dj {
        return 0.0;
    }
    let (from, bar) = (p.in_start_ms as f64, bar_ms(b));
    let (mut soft, mut beat) = (0.0, 0.0);
    for t in b.intro_bars.iter().map(|x| x.start_ms as f64).take_while(|&t| t < from) {
        let end = from.min(t + bar);
        let sung = if b.vocals.is_empty() {
            if moves::lead_voice(&b.intro_bars, t) { end - t } else { 0.0 }
        } else {
            b.vocals.iter().map(|x| (end.min(x.end_ms as f64) - t.max(x.start_ms as f64)).max(0.0)).sum()
        };
        *if moves::no_drums(b, t, t + bar) { &mut soft } else { &mut beat } += sung / 1000.0;
    }
    // A verse over sparse accompaniment still has a lead. Leave the
    // reduced price for a few quiet words before the music comes in.
    let quiet = if soft > 0.0 && b.head.as_ref().is_some_and(|head| {
        head.part(ear::VOICE).iter().take((p.in_start_ms / crate::types::Edge::LEVEL_MS).max(0) as usize)
            .filter(|&&v| -0.5 * f32::from(v) >= b.lufs - 12.0).count() as f64 * crate::types::Edge::LEVEL_MS as f64 >= bar
    }) { 0.0 } else { soft.min(OPENING_SOFT_S) };
    OPENING_SOFT_COST * quiet + OPENING_SUNG_COST * (soft - quiet + beat)
}

/// Per second of singing over the beat, of a soft opening, and how much of that is no verse yet.
pub(super) const OPENING_SUNG_COST: f64 = 0.3;
pub(super) const OPENING_SOFT_COST: f64 = 0.1;
pub(super) const OPENING_SOFT_S: f64 = 8.0;

/// Seconds of `a`'s singing after `p` has faded it out: heard only under the next song, or not at all. A DJ's next song
/// is up already, so a word is lost under it from halfway down.
pub(super) fn sung_cut_s(p: &TransitionPlan, a: &TrackAnalysis, style: MixStyle) -> f64 {
    if p.out_unsung_from_ms.is_some() {
        return 0.0;
    }
    let halfway = (p.out_fade_start_ms + p.out_fade_end_ms) as f64 / 2.0;
    let end = if style == MixStyle::Dj && p.kind.beat_matched() { p.out_start_ms as f64 + p.out_heard_ms(halfway) } else { faded_out(p).1 };
    if a.vocals.is_empty() {
        return (a.vocal_end_ms as f64 - end).max(0.0) / 1000.0;
    }
    a.vocals.iter().rev().take_while(|s| s.end_ms as f64 > end)
        .map(|s| s.end_ms as f64 - end.max(s.start_ms as f64)).sum::<f64>() / 1000.0
}

/// Seconds both leads of `p` sing at once, as it will be played: a DJ's next song waits with its singer.
pub(super) fn both_sing_s(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> f64 {
    if s.style != MixStyle::Dj || !holds_singers(s) || !p.kind.beat_matched() {
        return moves::lead_overlap(p, a, b);
    }
    let mut p = p.clone();
    bridge::hold_singer(&mut p, a, b, None);
    moves::lead_overlap(&p, a, b)
}
