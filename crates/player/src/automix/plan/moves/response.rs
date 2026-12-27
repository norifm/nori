//! Entrances that answer the ending in a gap between phrases.

use super::*;

/// A singer and kick that start together should arrive together. If the
/// match hides both, let the last shout resolve and answer it on the beat.
pub(in crate::automix::plan) fn answer_on_kick(mix: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    use crate::types::BandMove;
    let a = p.a;
    let step = Edge::LEVEL_MS;
    let opening = b.intro_bars.first()?;
    let kick_at = b.intro_beats.iter().find(|x| x.sure && x.downbeat)?.at_ms;
    let held = mix.held_back.is_some_and(|h| h.part == Part::Voice && h.at_ms - h.from_ms >= bar_ms(b) as i64);
    let buried = if held {
        mix.in_delay_ms > 0 && mix.out_glide.is_some() && opening.voice > 0.5
            && b.vocal_start_ms <= kick_at + bar_ms(b) as i64 / 2 && first_lead(b)? <= b.vocal_start_ms + 4 * step
    } else {
        mix.in_delay_ms == 0 && mix.in_fade_start_ms >= 1_000 && mix.held_back.is_none() && mix.out_glide.is_none()
            && opening.voice >= 0.75 && b.vocal_start_ms <= kick_at + step && first_lead(b)? <= kick_at + 2 * step
    };
    if p.s.style != MixStyle::Dj || !p.s.beat_match || !p.s.bass_swap || !mix.kind.beat_matched()
        || !buried || mix.in_start_ms > kick_at + step || mix.out_unsung_from_ms.is_some() || mix.in_loop.is_some() || mix.out_loop.is_some()
        || (mix.tempo_ratio - 1.0).abs() > 0.06 || !(0..=3 * step).contains(&kick_at)
        || !kick(opening) || opening.start_ms.abs_diff(kick_at) > step as u64 || b.vocal_end_ms <= kick_at {
        return None;
    }
    let (beat, true) = beat_of(a)? else { return None };
    let beat = beat.round() as i64;
    let bar = beat * bar_beats(a);
    let instrumental = !held && a.stop_ms > 0 && a.exit_ms == 0;
    // The last loud vowel may be a wordless answer to the timed line.
    // A soft backing part after it can play under the incoming pickup.
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let mut release = voice.iter().rposition(|&x| -0.5 * f32::from(x) >= a.lufs - 9.0)
        .map_or(0, |last| (a.duration_ms - voice.len() as i64 * step).max(0) + (last as i64 + 1) * step);
    // A sustained guitar can bleed into the estimated voice. Require
    // agreement between the timed words and the last four bars.
    let solo = instrumental && !a.vocals.is_empty() && a.vocal_end_ms + 4 * bar < a.stop_ms
        && a.outro_bars.len() >= 4 && a.outro_bars.iter().rev().take(4).all(|x| x.voice < 0.1);
    if solo { release = a.vocal_end_ms; }
    if !instrumental && (a.exit_ms <= mix.out_start_ms || (release - a.exit_ms).abs() > 2 * beat
        || release <= mix.out_start_ms + mix.in_fade_start_ms
        || !heard_singing(a, a.tail.as_ref(), true, (release - beat) as f64)?) {
        return None;
    }
    let strike = a.outro_beats.iter().rfind(|x| x.sure)?.at_ms;
    let running = !instrumental && strike > release;
    let at = if instrumental {
        // A final downbeat can be silent. Trust it only when the
        // previous three attacks count all the way up to the stop.
        a.outro_beats.iter().rfind(|x| x.downbeat && (
            x.at_ms.abs_diff(a.stop_ms) < (beat / 4) as u64 && (1..=3).all(|n| attack(&a.outro_beats, (x.at_ms - n * beat) as f64).is_some())
            || x.sure && x.at_ms + bar <= a.stop_ms && x.at_ms + 2 * bar >= a.stop_ms
        ))?.at_ms
    } else if running {
        a.outro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms >= release + beat / 2)?.at_ms
    } else {
        // After the drummer stops, count the ringing chord on that grid.
        if (strike - a.exit_ms).abs() > beat { return None; }
        strike + 2 * beat
    };
    let start = at - bar;
    let fade = if running { bar - beat / 2 } else { bar - beat };
    let end = if running { bar + 8 * beat / 5 } else { bar + beat / 3 };
    let end = if instrumental { end.min(p.room.out_dur.min(a.silence_end_ms) - start) } else { end };
    if start < a.silence_start_ms || start + fade < release || end < bar - beat / 4 || !instrumental && at > release + bar + step
        || a.vocals.iter().any(|v| v.end_ms > start + fade) || !solo && heard_singing(a, a.tail.as_ref(), true, at as f64)?
        || start + end > p.room.out_dur.min(a.silence_end_ms) || 2 * bar > p.room.max_len || 2 * bar > p.room.in_dur
        || Ending::of(a, p.room.out_dur).skipped((start + end) as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    let mut m = blank(TransitionKind::MixRampFade, start, 0, 2 * bar, "opening kick and voice on the closing beat".into());
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.in_delay_ms = bar - kick_at;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = m.in_delay_ms + (kick_at / 2).max(DECLICK_MS as i64);
    m.out_fade_start_ms = fade;
    m.out_fade_end_ms = end;
    m.bass_swap = Some(BassSwap { at_ms: bar - step, len_ms: step - 20, cut_hz: BASS_CUT_HZ });
    let window = if running { Window { start_ms: bar - beat, end_ms: bar + beat * 2 / 3 } } else { Window { start_ms: bar - 2 * beat, end_ms: bar } };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(if running { -4.0 } else { -3.0 }), high: band(if running { -4.0 } else { -5.0 }) });
    let send = Window { start_ms: bar - 2 * beat, end_ms: bar };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 2.4, low_cut_hz: 370.0, ..short_room(send) });
    if running && mix.tempo_ratio != 1.0 {
        m.tempo_ratio = mix.tempo_ratio;
        m.keep_pitch = mix.keep_pitch;
        m.bend = Some(Bend { start_ms: bar, end_ms: 2 * bar });
    }
    Some(m)
}

/// Repeat the drums in the gap between a complete hook and its
/// fading answer. Both sides must already pulse at the same speed.
fn loop_after_hook(p: &Pair, b: &TrackAnalysis, pulse: f64, next: f64) -> Option<TransitionPlan> {
    use crate::types::BandMove;
    let a = p.a;
    let bar = (4.0 * pulse).round() as i64;
    let beat = pulse.round() as i64;
    let at = attack(&a.outro_beats, a.exit_ms as f64)? as i64;
    let end = attack(&a.outro_beats, at as f64 + 2.0 * pulse)? as i64;
    let head = b.intro_bars.first()?;
    if !p.s.bass_swap || p.s.previous == Some(TransitionKind::LoopRamp) || (next - pulse).abs() > 4.0
        || end - at < beat || head.voice < 0.65 || head.low_db > -10.0 || head.level_db > -5.0
        || b.vocal_start_ms > 3 * beat || b.drop_ms < 5 * bar || head.start_ms.abs_diff(bar) > 40
        || !no_drums(b, 0.0, (3 * bar) as f64) || !drums_on(a, at as f64, end as f64)
        || bar_at(&a.outro_bars, (at - beat) as f64)?.repeat4.is_none_or(|v| v < 0.65)
        || !a.vocals.iter().any(|v| v.end_ms <= at && v.end_ms >= at - beat)
        || a.vocals.iter().any(|v| v.start_ms < end && v.end_ms > at)
        || (at..end).step_by(Edge::LEVEL_MS as usize).any(|ms| heard_singing(a, a.tail.as_ref(), true, ms as f64) != Some(false)) {
        return None;
    }
    let mut m = handover(TransitionKind::LoopRamp, (at - bar) as f64, bar as f64, 0.0, (6 * bar) as f64);
    m.out_loop = Some(OutLoop { at_ms: bar, ms: end - at, rounds: None });
    m.in_fade_end_ms = bar + 7 * beat / 8;
    m.out_fade_start_ms = bar + 3 * beat;
    m.out_fade_end_ms = 5 * bar;
    let window = Window { start_ms: bar - beat, end_ms: bar + 3 * beat };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-11.0), high: band(-4.0) });
    m.bass_swap = Some(BassSwap { at_ms: 4 * bar - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: 4 * bar, end_ms: 5 * bar + 2 * beat };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: 2.8 });
    m.reason = "two beats after the hook under the opening voice".into();
    Some(m)
}

/// A final shout on a downbeat can leave a drum tail after the
/// singer stops. Start the answering figure on the next beat, so its
/// pickup is already in motion when the drums recede.
fn after_shout(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis, beat: i64, hit: i64) -> Option<TransitionPlan> {
    let a = p.a;
    let last = a.outro_beats.iter().rfind(|x| x.sure)?;
    let at = last.at_ms + beat;
    let voice = first_lead(b)?;
    if !last.downbeat || !a.vocals.is_empty() || !(last.at_ms..=at).contains(&a.vocal_end_ms)
        || !(0..beat).contains(&hit) || !(hit..=hit + beat * 2).contains(&voice)
        || b.vocal_start_ms <= voice + beat || !no_drums(b, 0.0, bar_ms(b))
        || old.in_start_ms.abs_diff(hit) > Edge::LEVEL_MS as u64 || old.out_start_ms + old.in_delay_ms < at + beat / 2
        || !bridge::fades_away(a, last.at_ms, a.silence_end_ms)
        || !heard_singing(a, a.tail.as_ref(), true, last.at_ms as f64)?
        || heard_singing(a, a.tail.as_ref(), true, (at + beat) as f64)? {
        return None;
    }
    let mut m = handover(TransitionKind::MixRampFade, (at - 4 * beat) as f64, (4 * beat - hit) as f64, 0.0, (16 * beat) as f64);
    m.in_fade_end_ms = 4 * beat - hit / 6;
    m.out_fade_start_ms = 4 * beat;
    m.out_fade_end_ms = 4 * beat + 9 * beat / 4;
    let send = Window { start_ms: beat + beat / 4, end_ms: 4 * beat };
    m.reverb = Some(Reverb { wet_db: -4.0, decay_s: 3.6, low_cut_hz: 370.0, freeze_ms: 11 * beat / 4, ..short_room(send) });
    m.reason = "the opening figure answers the final shout".into();
    Some(m)
}

/// Answer a completed line or a final hit with the next pickup.
pub(in crate::automix::plan) fn answer_ending(old: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let (pulse, true) = beat_of(a)? else { return None };
    let next = beat_of(b)?.0;
    let beat = pulse.round() as i64;
    let bar = (4.0 * pulse).round() as i64;
    if p.s.style != MixStyle::Dj || !p.s.filter_effects || !p.s.beat_match || !grid_ok(b)
        || bar_beats(a) != 4 || bar_beats(b) != 4 || old.held_back.is_some() || old.out_unsung_from_ms.is_some()
        || old.echo.is_some() || old.in_loop.is_some() || old.out_loop.is_some() || old.tempo_ratio != 1.0
        || a.gap_ms > 0 || b.vocal_start_ms <= 0 || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let kick = b.intro_beats.iter().find(|x| x.sure && x.downbeat)?.at_ms;
    let mut m = if a.stop_ms > 0 {
        pickup::meet_stop(old, p, b, pulse, next, kick)?
    } else if a.exit_ms == 0 && old.in_start_ms > 0 && old.high_pass.is_some() {
        after_shout(old, p, b, beat, kick)?
    } else if a.exit_ms == 0 && old.in_start_ms == 0 && old.high_pass.is_some() && old.out_fade_start_ms > old.in_delay_ms {
        pickup::after_last_word(p, b, pulse, next)?
    } else if a.exit_ms <= 0 || old.out_start_ms.abs_diff(a.exit_ms) > bar as u64
        || !bridge::fades_away(a, a.exit_ms, a.silence_end_ms) {
        return None;
    } else if old.in_start_ms.abs_diff(kick) <= Edge::LEVEL_MS as u64 && old.high_pass.is_some()
        && old.out_start_ms.abs_diff(a.exit_ms) < (beat / 4) as u64 && old.in_delay_ms > 0 {
        pickup::drum_reply(p, b, pulse, next, kick)?
    } else if old.in_start_ms >= 2 * bar && (old.in_start_ms - b.drop_ms).abs() < Edge::LEVEL_MS
        && b.vocal_start_ms as f64 <= 2.0 * next && b.drop_ms as f64 >= 7.0 * next && kick > 0 && kick < beat {
        // A count-in over a guitar fill. Land the first stroke on a
        // measured beat two beats after the end of the sung phrase.
        let line = a.vocals.iter().rev().find(|v| v.end_ms <= a.exit_ms)?;
        if a.exit_ms - line.end_ms < bar || a.exit_ms - line.end_ms > 2 * bar { return None; }
        let at = attack(&a.outro_beats, (line.end_ms + 2 * beat) as f64)? as i64;
        if a.vocals.iter().any(|v| v.start_ms < at + beat && v.end_ms > at - beat)
            || heard_singing(a, a.tail.as_ref(), true, at as f64)? { return None; }
        let mut m = handover(TransitionKind::MixRampFade, (at - bar) as f64, (bar - kick) as f64, 0.0, b.drop_ms as f64 + (bar - kick) as f64);
        m.in_fade_end_ms = m.in_delay_ms + 4 * kick / 5;
        m.out_fade_start_ms = bar - 2 * beat / 3;
        m.out_fade_end_ms = bar + beat / 6;
        let send = Window { start_ms: bar - 7 * beat / 4, end_ms: bar - DECLICK_MS as i64 };
        m.reverb = Some(Reverb { wet_db: -6.0, decay_s: 3.2, ..short_room(send) });
        m.reason = "the full count-in after the last line".into();
        m
    } else if old.in_start_ms == 0 && old.in_delay_ms > 0 && old.high_pass.is_some()
        && (8.0..13.0).contains(&(b.vocal_start_ms as f64 / next)) && (2.0..4.0).contains(&(kick as f64 / next))
        && old.out_fade_end_ms - old.in_delay_ms > 10 * beat && old.out_start_ms.abs_diff(a.exit_ms) < (beat / 4) as u64
        && a.vocals.is_empty() {
        // Let the last syllable repeat once at the new pulse. Keep
        // the pickup itself dry all the way to its first kick.
        let at = attack(&a.outro_beats, a.exit_ms as f64)? as i64;
        if !heard_singing(a, a.tail.as_ref(), true, at as f64)?
            || heard_singing(a, a.tail.as_ref(), true, (at + beat) as f64)? { return None; }
        let delay = bar + beat / 2;
        let mut m = handover(TransitionKind::MixRampFade, (at - bar) as f64, delay as f64, 0.0, (delay + b.vocal_start_ms + 2 * beat) as f64);
        m.in_fade_end_ms = delay + beat / 10;
        m.out_fade_start_ms = bar;
        m.out_fade_end_ms = delay + beat / 4;
        let send = Window { start_ms: bar - 3 * beat / 4, end_ms: bar + beat / 4 };
        m.echo = Some(Echo { delay_ms: echo_delay(next).round() as i64, send: Some(send), feedback: 0.42, wet_db: -6.0,
            band: Some(Band { low_hz: 390.0, high_hz: 6_200.0 }), duck: None });
        m.reverb = Some(Reverb { wet_db: -9.0, decay_s: 2.1, ..short_room(send) });
        m.reason = "last accent echoing into the pickup".into();
        m
    } else if old.in_start_ms < 3 * Edge::LEVEL_MS && old.out_start_ms > a.exit_ms
        && old.in_fade_end_ms - old.in_delay_ms > 2 * beat {
        loop_after_hook(p, b, pulse, next)?
    } else {
        return None;
    };
    let leave = m.out_start_ms as f64 + m.out_held_ms();
    if m.out_start_ms < a.silence_start_ms || leave > p.room.out_dur as f64
        || m.duration_ms > p.room.max_len || m.duration_ms > p.room.in_dur || m.in_fade_end_ms <= m.in_delay_ms
        || Ending::of(a, p.room.out_dur).skipped(leave) > MAX_SKIP_MS as f64 {
        return None;
    }
    m.in_fade_start_ms = m.in_delay_ms;
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.takeover_ms = bridge::takeover(&m, a, b);
    Some(m)
}
