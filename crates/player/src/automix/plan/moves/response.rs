//! Entrances that answer the ending in a gap between phrases.

use super::*;

/// A band slows to a stop on beat four. Let its last interval set the
/// next downbeat, then play the pickup and the kick at their own speed.
pub(in crate::automix::plan) fn after_slowdown(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    let (pulse, _) = beat_of(a)?;
    let (next, true) = beat_of(b)? else { return None };
    let beat = next.round() as i64;
    let bar = 4 * beat;
    let ending = Ending::of(a, room.out_dur);
    ending.ring_out()?;
    let [.., one, two, three, four] = a.outro_beats.as_slice() else { return None };
    // Even a steady recording may slow deliberately. Require four
    // real attacks ending at the stop so a trailing echo cannot set the pace.
    if bar_beats(a) != 4 || bar_beats(b) != 4 || a.gap_ms > 0
        || !one.sure || !one.downbeat || four.at_ms.abs_diff(ending.exit as i64) > Edge::LEVEL_MS as u64
        || [(one, two), (two, three), (three, four)].iter().any(|(x, y)| {
            let interval = (y.at_ms - x.at_ms) as f64;
            !y.sure || y.downbeat || interval < pulse * (1.0 + crate::automix::curve::SLOWS_FAR) || (interval / next - 1.0).abs() > 0.12
        }) {
        return None;
    }
    let land = four.at_ms + (four.at_ms - three.at_ms);
    let start = land - bar;
    let hit = b.drop_ms;
    let cue = hit - bar;
    // Leave timed words alone. The opening must begin with a voice on
    // its own and the downbeat must be the actual return of the drums.
    if !b.vocals.is_empty() || !(0..=beat).contains(&(b.vocal_start_ms - b.silence_start_ms))
        || b.vocal_end_ms <= hit || !solo_at(b, b.vocal_start_ms)
        || !(bar..=MAX_SKIP_MS).contains(&(cue - b.silence_start_ms))
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 35)
        || (drums_in(b)? - hit as f64).abs() > 35.0 || !no_drums(b, b.silence_start_ms as f64, cue as f64)
        || a.vocal_end_ms > land - 2 * beat || start < a.silence_start_ms.max(0) || land + bar > ending.music_end as i64
        || cue < 0 || hit + bar > room.in_dur || 2 * bar > room.max_len {
        return None;
    }
    let mut m = blank(TransitionKind::MixRampFade, start, cue, 2 * bar, "first kick on the downbeat after a slowdown".into());
    m.in_gain_db = loudness_trim(Some(a), Some(b), s);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_fade_end_ms = 2 * beat;
    m.out_fade_start_ms = bar - 120;
    m.out_fade_end_ms = bar + 2 * beat;
    if s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: bar - beat, len_ms: beat, cut_hz: BASS_CUT_HZ });
    }
    m.takeover_ms = Some(bar);
    Some(m)
}

/// A live sign-off can be the only line left in a long instrumental
/// ending. Let it finish. The remaining crowd can ring under the new
/// pickup instead of hiding the first line behind a slow fade.
pub(in crate::automix::plan) fn after_signoff(m: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let off = m.out_unsung_from_ms?;
    let (last, rest) = a.vocals.split_last()?;
    let beat = beat_of(a)?.0.round() as i64;
    let bar = beat * bar_beats(a);
    let first = b.vocal_start_ms - m.in_start_ms;
    if last.start_ms < off || last.end_ms - last.start_ms > bar || last.end_ms != a.vocal_end_ms
        || rest.last().is_some_and(|line| line.end_ms > m.out_start_ms)
        || first < MIN_FADE_MS || b.vocal_end_ms <= b.vocal_start_ms
        || m.wall_of_in_song(first as f64) + MIN_FADE_MS as f64 > m.in_fade_end_ms as f64
        || m.out_start_ms as f64 + m.out_heard_ms(m.in_fade_end_ms as f64) >= last.start_ms as f64 {
        return None;
    }
    let cue = music_start(Some(b), p.room.in_dur);
    let lead = (first_lead(b)?.min(b.vocal_start_ms) - cue).min(3_000);
    let length = lead + 2 * bar;
    let start = a.silence_end_ms.min(p.room.out_dur) - length;
    if lead < 2 * beat || start < last.end_ms || length > p.room.max_len || cue + length > p.room.in_dur {
        return None;
    }
    let mut q = blank(TransitionKind::ReverbWash, start, cue, length, "the opening riff after a live sign-off".into());
    q.in_fade_end_ms = lead / 2;
    q.out_fade_start_ms = lead;
    q.out_fade_end_ms = lead + bar;
    q.in_high_pass = Some(Sweep { start_ms: 0, end_ms: lead, from_hz: 300.0, to_hz: 20.0 });
    q.reverb = Some(short_room(Window { start_ms: lead - 2 * beat, end_ms: lead + beat }));
    q.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    Some(q)
}

/// Keep a fading band's pulse under the first line. At similar tempos
/// the first kick can take the last downbeat at the recorded speed,
/// without ducking the words before it or removing either singer.
pub(in crate::automix::plan) fn over_fade(p: &Pair, b: &TrackAnalysis, ear: &ear::Ear) -> Option<TransitionPlan> {
    use crate::types::BandMove;
    let a = p.a;
    if p.s.style != MixStyle::Dj || !p.s.beat_match || !p.s.filter_effects || !p.s.bass_swap
        || a.exit_ms <= 0 || a.stop_ms > 0 || a.gap_ms > 0 || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let (pulse, true) = beat_of(a)? else { return None };
    let (next, true) = beat_of(b)? else { return None };
    let beat = next.round() as i64;
    let bar = beat * bar_beats(b);
    let onset = first_lead(b)?;
    let word = onset.min(b.vocal_start_ms);
    let cue = music_start(Some(b), p.room.in_dur);
    if (pulse / next - 1.0).abs() > 0.01 || word - cue < 2 * bar || word - cue > UNDER_MAX_MS as i64
        || onset.abs_diff(b.vocal_start_ms) > 1_000 {
        return None;
    }
    let at = a.outro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms.abs_diff(a.exit_ms) <= 35)?.at_ms;
    let hit = b.intro_bars.iter().find(|x| x.start_ms >= word && kick(x) && x.level_db >= -LEAP_UNDER_DB)?.start_ms;
    let kick = b.intro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 35)?.at_ms;
    let lead = kick - cue;
    let start = at - lead;
    let length = lead + 6 * beat;
    if !(beat..bar).contains(&(kick - word)) || !no_drums(b, cue as f64, (kick - Edge::LEVEL_MS) as f64)
        || !drums_on(a, (at - bar) as f64, at as f64) || !bridge::fades_away(a, at - bar, a.silence_end_ms)
        || start < a.silence_start_ms || at + 2 * beat > p.room.out_dur.min(a.silence_end_ms)
        || length > p.room.max_len || cue + length > p.room.in_dur
        || Ending::of(a, p.room.out_dur).skipped((at + 2 * beat) as f64) > MAX_SKIP_MS as f64 {
        return None;
    }
    // Timed lyrics can span a repeating chorus well into the fade.
    // Only a quiet backing voice may continue under the new pickup.
    let voice = a.tail.as_ref()?.part(ear::VOICE);
    let base = a.duration_ms - voice.len() as i64 * Edge::LEVEL_MS;
    let first = start + word - cue;
    let from = (first - base) / Edge::LEVEL_MS;
    if first < base || from as usize >= voice.len() || voice[from as usize..].iter().any(|&v| -0.5 * f32::from(v) > a.lufs - 10.0) {
        return None;
    }
    let mut m = blank(TransitionKind::MixRampFade, start, cue, length, "opening pickup over the fading drums".into());
    let up = (word - cue - Edge::LEVEL_MS).min(lead - 3 * beat);
    m.fade_curve = FadeCurve::SineSquared;
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.in_fade_end_ms = up;
    m.out_fade_start_ms = lead;
    m.out_fade_end_ms = lead + 2 * beat;
    m.bass_swap = Some(BassSwap { at_ms: lead - beat / 3, len_ms: beat / 3, cut_hz: BASS_CUT_HZ });
    let window = Window { start_ms: up - beat, end_ms: lead - beat };
    m.out_eq = Some(DeckEq { low: None, mid: Some(BandMove { window, db: -4.0 }), high: Some(BandMove { window, db: -1.5 }) });
    m.high_pass = Some(Sweep { start_ms: up, end_ms: lead + beat, from_hz: 24.0, to_hz: 420.0 });
    let send = Window { start_ms: up - 2 * beat, end_ms: lead - 2 * beat };
    m.reverb = Some(Reverb { wet_db: -6.0, decay_s: 2.7, low_cut_hz: 370.0, freeze_ms: beat, ..short_room(send) });
    let heard = ear.hear(&m);
    if ear.hole_at_entry(&m) > HOLE_MATCHED_MOST || heard.holes_s > 0.0 || heard.voices_s * 1000.0 >= bar_ms(b) || heard.cut_s > CLASH_LEAST_S {
        return None;
    }
    m.takeover_ms = bridge::takeover(&m, a, b);
    Some(m)
}

/// A long beat match can mute the whole opening chant. Instead,
/// trade downbeats after the last sung line, with the three following
/// beats still on the same clock.
pub(in crate::automix::plan) fn trade_bar(mix: &TransitionPlan, p: &Pair, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let a = p.a;
    let h = mix.held_back.filter(|h| h.part == Part::Voice)?;
    let (pulse, true) = beat_of(a)? else { return None };
    let (next, true) = beat_of(b)? else { return None };
    let ratio = next / pulse;
    let beat = pulse.round() as i64;
    let word = a.vocal_end_ms;
    let first = b.intro_beats.first()?;
    if p.s.style != MixStyle::Dj || !p.s.bass_swap || !p.s.beat_match || !p.s.filter_effects
        || !mix.kind.beat_matched() || mix.in_loop.is_some() || mix.out_loop.is_some()
        || bar_beats(a) != 4 || bar_beats(b) != 4 || !first.downbeat || !first.sure
        || (mix.tempo_ratio - ratio).abs() > 0.001 || (ratio - 1.0).abs() > tempo_limit(p.s).min(0.06)
        || word <= 0 || !(0..beat).contains(&first.at_ms) || b.vocal_start_ms > 4 * beat
        || first_lead(b)? > 4 * beat || h.at_ms - h.from_ms < 4 * beat
        || no_drums(b, first.at_ms as f64, first.at_ms as f64 + 3.0 * next) {
        return None;
    }
    let at = a.outro_beats.iter().find(|x| x.at_ms > word && x.sure && x.downbeat)?.at_ms;
    let lead = 2 * beat;
    let start = at - lead;
    let end = at + 3 * beat;
    if at > word + 4 * beat || start < a.silence_start_ms || end > p.room.out_dur.min(a.silence_end_ms)
        || end - start > p.room.max_len || first.at_ms as f64 + 4.0 * next > p.room.in_dur as f64
        || Ending::of(a, p.room.out_dur).skipped(end as f64) > MAX_SKIP_MS as f64
        || !drums_on(a, (at - beat) as f64, end as f64) || heard_singing(a, a.tail.as_ref(), true, at as f64)? {
        return None;
    }
    let mut m = blank(TransitionKind::BeatMatched, start, 0, end - start, "downbeats together after the last line".into());
    m.tempo_ratio = ratio;
    m.keep_pitch = p.s.keep_pitch;
    if ratio != 1.0 {
        return_to_tempo(&mut m, b, easing_bars(ratio));
    }
    m.in_gain_db = loudness_trim(Some(a), Some(b), p.s);
    m.in_delay_ms = lead - (first.at_ms as f64 / ratio).round() as i64;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = lead.max(m.in_delay_ms + 35);
    m.out_fade_start_ms = lead;
    m.fade_curve = FadeCurve::SineSquared;
    m.bass_swap = Some(BassSwap { at_ms: lead - beat / 3, len_ms: beat / 3, cut_hz: BASS_CUT_HZ });
    warp::entrance_holds(&m, &warp::Kept::of(a, b), lead as f64).then_some(m)
}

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

/// A half-heard spoken pickup can clash with the old acoustic ending.
/// If the opening was already cued mid-line, answer the last word
/// with the brief vocal rest on the drop.
fn after_acoustic(old: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64) -> Option<TransitionPlan> {
    let line = a.vocals.last()?.end_ms;
    let hit = b.drop_ms;
    let enter = old.out_start_ms + old.in_heard_ms();
    if a.exit_ms <= 0 || a.stop_ms > 0 || enter <= a.exit_ms || line <= enter || line >= a.silence_end_ms
        || hit <= old.in_start_ms || hit - b.silence_start_ms > MAX_SKIP_MS
        || b.vocal_start_ms + 4 * beat >= old.in_start_ms || b.vocals.is_empty()
        || old.in_start_ms.abs_diff(hit - old.out_fade_start_ms + old.in_delay_ms) > Edge::LEVEL_MS as u64
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= 35)
        || drums_on(a, enter as f64, line as f64) || !no_drums(b, old.in_start_ms as f64, (hit - beat) as f64)
        || !heard_singing(b, b.head.as_ref(), false, (hit - beat) as f64)?
        || heard_singing(b, b.head.as_ref(), false, hit as f64)?
        || !sings_over(b, b.head.as_ref(), false, (hit + 2 * beat) as f64, LANDS_UNDER_DB)? {
        return None;
    }
    let at = line - beat / 2;
    let mut over = (enter..at).step_by(Edge::LEVEL_MS as usize);
    if heard_singing(a, a.tail.as_ref(), true, at as f64)? || !over.any(|x| heard_singing(a, a.tail.as_ref(), true, x as f64) == Some(true)) {
        return None;
    }
    let lead = 2 * beat;
    let pre = beat / 8;
    let mut m = handover(TransitionKind::ReverbWash, (at - lead) as f64, (lead - pre) as f64, (hit - pre) as f64, (7 * beat) as f64);
    m.out_fade_start_ms = lead - 5 * beat / 6;
    m.out_fade_end_ms = lead + 5 * beat / 6;
    m.in_fade_end_ms = lead;
    m.high_pass = Some(Sweep { start_ms: 0, end_ms: lead, from_hz: 24.0, to_hz: 465.0 });
    let send = Window { start_ms: 0, end_ms: lead };
    m.reverb = Some(Reverb { wet_db: -7.0, decay_s: 2.7, low_cut_hz: 370.0, freeze_ms: 3 * beat / 4, ..short_room(send) });
    let window = Window { start_ms: lead + beat / 4, end_ms: lead + 7 * beat / 2 };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -3.5 });
    m.reason = "first kick after the acoustic ending".into();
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
    let reply = pickup::opening_tag(old, p, b, beat)
        .or_else(|| after_acoustic(old, a, b, next.round() as i64))
        .or_else(|| pickup::meet_break(old, a, b, pulse))
        .or_else(|| pickup::before_break(old, p, b, pulse, next))
        .or_else(|| pickup::last_crash(old, p, b, beat, kick))
        .or_else(|| pickup::final_strike(old, a, b, beat, next.round() as i64))
        .or_else(|| pickup::call_before_drop(old, a, b, next.round() as i64));
    let mut m = if let Some(join) = reply {
        join
    } else if a.stop_ms > 0 {
        pickup::carry_fill(old, a, b, next.round() as i64).or_else(|| pickup::meet_stop(old, p, b, pulse, next, kick))?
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
    if !make_room(&mut m, a, b) { return None; }
    m.takeover_ms = bridge::takeover(&m, a, b);
    Some(m)
}
