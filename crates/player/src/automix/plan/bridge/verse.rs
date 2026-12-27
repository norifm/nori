//! Put an opening line on a musical boundary when the chosen mix
//! would play the words behind a closed fader.

use super::{LATER_LEAST_MS, STEP};
use crate::automix::plan::{self, ear, moves, warp};
use crate::types::{BandMove, BassSwap, DeckEq, FaderRide, Part, TrackAnalysis, TransitionKind, TransitionPlan, Window};

pub(in crate::automix::plan) fn opening_line(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, max_change: f64) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    if m.kind != TransitionKind::BeatMatched || plan::bar_beats(a) != 4 || plan::bar_beats(b) != 4
        || b.vocal_end_ms <= b.vocal_start_ms || m.in_loop.is_some() || m.out_loop.is_some()
        || m.brake.is_some() || m.roll.is_some() || m.opening.is_some() || m.reverb.is_some() || m.echo.is_some()
        || m.in_eq.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.mid_dip.is_some()
        || m.fader_ride.is_some_and(|r| r.outgoing) {
        return None;
    }
    after_intro(m, a, b, ear, swap)
        .or_else(|| pickup_on_one(m, a, b, ear, swap))
        .or_else(|| over_riff(m, a, b, ear, swap, max_change))
        .or_else(|| over_groove(m, a, b, ear, swap, max_change))
        .or_else(|| after_accent(m, a, b, ear, swap, max_change))
        .or_else(|| repeat_pickup(m, a, b, ear, swap, max_change))
        .or_else(|| after_echo(m, a, b, ear, swap, max_change))
        .or_else(|| uncover_line(m, a, b, ear, swap))
        .or_else(|| over_backing(m, a, b, swap))
        .or_else(|| wait_for_word(m, a, b, ear, swap, max_change))
        .or_else(|| restore_intro(m, a, b, ear, swap, max_change))
        .or_else(|| answer_on_one(m, a, b, ear, max_change))
}

/// When the cue is on the first word, the whole fade can fall on
/// the verse. Start the guitar or chant a whole number of bars back.
/// Keep the bass exchange and check the new beats against the old kit.
fn restore_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let first = b.vocals.first()?.start_ms;
    if first != b.vocal_start_ms || m.in_fade_start_ms != m.in_delay_ms || m.held_back.is_some()
        || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms) || m.bend.is_some()
        || m.out_eq.is_some_and(|eq| eq.low.is_some()) || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let bars = ((m.in_start_ms - b.silence_start_ms) as f64 / bar).round();
    let intro = first - m.in_start_ms;
    if bars < 1.0 || !(0..bar as i64).contains(&intro) { return None; }
    let word = m.wall_of_in_song(intro as f64).max(m.in_delay_ms as f64);
    if word + 4.0 * beat as f64 > m.in_fade_end_ms as f64
        || m.out_start_ms as f64 + m.out_heard_ms(word) + STEP as f64 / 2.0 < a.vocal_end_ms as f64
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(m.in_start_ms) <= (STEP / 2) as u64)
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(first) > (3 * STEP) as u64 { return None; }
    let cue = (m.in_start_ms - (bars * bar).round() as i64).max(b.silence_start_ms);
    // A chant can punctuate the pickup. Don't back up into a continuous line.
    let voice = b.head.as_ref()?.part(ear::VOICE);
    let pickup = voice.get((cue / STEP) as usize..(m.in_start_ms / STEP) as usize)?;
    if pickup.iter().filter(|&&v| -0.5 * f32::from(v) >= b.lufs - moves::LEAD_UNDER_DB).count() * 2 > pickup.len() {
        return None;
    }
    // Keep an entry that can already expose the whole verse and
    // release the old band on the bass change.
    if m.noise.is_some() {
        let mut opening = m.clone();
        super::open_verse(&mut opening, a, b, a.duration_ms);
        if opening.in_fade_end_ms < m.in_fade_end_ms && opening.out_fade_end_ms < m.out_fade_end_ms { return None; }
    }
    let mut q = m.clone();
    q.in_start_ms = cue;
    let fade = (((first - cue) as f64 / m.tempo_ratio).round() as i64 - beat / 3).min(7 * beat);
    if fade < beat { return None; }
    let place = |q: &mut TransitionPlan| place_pickup(q, a, b, swap.at_ms, m.in_delay_ms, fade, max_change);
    if !place(&mut q) {
        // The outro may slow after the bass changes hands. Finish on
        // its measured exit only if the beats hold right up to it.
        let end = m.wall_of_out_song((a.exit_ms - m.out_start_ms) as f64).round() as i64;
        if m.out_tail.is_none() || m.in_key.is_some() || !m.out_rates.is_empty()
            || a.exit_ms <= 0 || a.silence_end_ms - a.exit_ms > plan::MAX_SKIP_MS
            || end < swap.at_ms + swap.len_ms + 2 * beat || end >= m.out_fade_end_ms
            || end <= m.out_fade_start_ms + beat || m.high_pass.is_some_and(|p| p.end_ms > end)
            || end <= m.low_pass?.start_ms { return None; }
        q = m.clone();
        q.in_start_ms = cue;
        q.duration_ms = end;
        q.out_fade_end_ms = end;
        q.out_tail = None;
        q.low_pass.as_mut()?.end_ms = m.low_pass?.end_ms.min(end);
        if !place(&mut q) { return None; }
    }
    let line = q.wall_of_in_song((first - q.in_start_ms) as f64).round() as i64;
    if line < q.in_fade_end_ms || line > swap.at_ms { return None; }
    let start_ms = (line - 4 * beat).max(q.in_delay_ms);
    // If the original mix held the singer back, take the competing
    // mids out of the old deck before the first syllable instead.
    if m.vocal_duck.is_some_and(|d| d.until_ms > line) {
        clear_line(&mut q, Window { start_ms, end_ms: line }, -8.0, -3.0);
    } else {
        let end_ms = (swap.at_ms + 4 * beat).min(q.out_fade_end_ms);
        clear_line(&mut q, Window { start_ms, end_ms }, -5.0, -2.75);
    }
    if covered(&ear.hear(m), &ear.hear(&q)) { return None; }
    q.reason = "beat-matched, opening the instrumental before the first word".into();
    Some(q)
}

/// A chorus on the first downbeat needs the drum pickup before it.
/// The planner may already have chosen to leave a fading refrain
/// early. Use the last complete line in the chosen phrase.
fn answer_on_one(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, max_change: f64) -> Option<TransitionPlan> {
    let last = a.vocals.last()?;
    let first = b.vocals.first()?.start_ms;
    if first != b.vocal_start_ms || m.in_delay_ms != 0 || m.out_glide.is_some() || !m.out_rates.is_empty()
        || m.out_unsung_from_ms.is_some() || m.held_back.is_some() || m.out_tail.is_some()
        || m.in_key.is_some() || m.high_pass.is_some() || m.bend.is_some() || a.gap_ms > 0 || a.stop_ms > 0
        || !(60.0..=240.0).contains(&a.bpm) || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let one = b.intro_beats.iter().find(|x| x.sure && x.downbeat)?.at_ms;
    let beat = (plan::bar_ms(a) / 4.0).round() as i64;
    let word = first - m.in_start_ms;
    if m.in_start_ms.abs_diff(one) > (STEP / 2) as u64 || !(0..=2 * beat).contains(&word)
        || m.wall_of_in_song(word as f64) + (4 * beat) as f64 > m.in_fade_start_ms as f64
        || last.start_ms <= m.out_start_ms || last.end_ms <= m.out_start_ms + m.in_fade_start_ms
        || moves::first_lead(b)?.abs_diff(first) > (3 * STEP) as u64 { return None; }
    let hit = a.outro_beats.iter().find(|x| x.sure && x.downbeat && x.at_ms >= last.end_ms)?.at_ms;
    let hand = hit - m.out_start_ms;
    let lead = ((one - b.silence_start_ms) as f64 / m.tempo_ratio).round() as i64;
    let end = hand + 3 * beat;
    if hit - last.end_ms > 2 * beat || lead < beat || lead > 4 * beat || hand < lead.max(2 * beat)
        || end > m.out_fade_end_ms || a.silence_end_ms - hit > plan::MAX_SKIP_MS { return None; }
    let mut q = m.clone();
    q.in_start_ms = b.silence_start_ms;
    q.vocal_duck = None;
    q.fader_ride = None;
    q.highs_in = None;
    q.noise = None;
    q.out_fade_start_ms = hand - 2 * beat;
    q.out_fade_end_ms = end;
    q.bass_swap = Some(BassSwap { at_ms: hand - beat / 2, len_ms: beat, ..m.bass_swap? });
    q.low_pass = Some(plan::low_pass(q.out_fade_start_ms, end, plan::SWEEP_TO_HZ_MATCHED));
    if !place_pickup(&mut q, a, b, hand, hand - lead, lead - STEP / 2, max_change) { return None; }
    q.reverb = Some(crate::types::Reverb {
        send: Window { start_ms: q.out_fade_start_ms, end_ms: hand - STEP / 2 },
        wet_db: -8.0, decay_s: 2.1, freeze_ms: 0, low_cut_hz: 360.0, phrase_db: None, landing_db: None, fill_break: false,
    });
    let heard = ear.hear(&q);
    if heard.voices_s > plan::CLASH_LEAST_S || heard.holes_s > ear.hear(m).holes_s { return None; }
    q.reason = "beat-matched, the drum pickup answers the refrain".into();
    Some(q)
}

/// Removing the old singer can leave a loud breakbeat over the
/// next line. Let the kit carry a drumless verse, but open the
/// voice before the first word and soften the returning snare.
fn over_backing(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, swap: BassSwap) -> Option<TransitionPlan> {
    let off = m.out_unsung_from_ms?;
    let first = b.vocal_start_ms;
    if first <= m.in_start_ms || m.held_back.is_some() || m.noise.is_some() || m.vocal_duck.is_some()
        || m.out_eq.is_some_and(|eq| eq.low.is_some()) || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let beat = (60_000.0 / b.intro_bpm / m.tempo_ratio).round() as i64;
    let line = m.wall_of_in_song((first - m.in_start_ms) as f64).round() as i64;
    let at = m.out_start_ms + m.out_heard_ms(line as f64).round() as i64;
    if off > at || line < m.in_delay_ms + 4 * beat || m.in_fade_end_ms < line || swap.at_ms < line + 12 * beat
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(first) > (2 * beat) as u64
        || !moves::no_drums(b, first as f64, first as f64 + 2.0 * plan::bar_ms(b)) { return None; }
    let tail = a.tail.as_ref()?;
    let backing = |part| {
        let data = tail.part(part);
        super::Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data }.db(at + 2_000, 3_000 / STEP)
    };
    let voice = super::Levels { start: 0, data: b.head.as_ref()?.part(ear::VOICE) };
    let voice_db = voice.db(first, 3_000 / STEP)? - b.lufs;
    if voice_db < -12.0 || backing(ear::DRUMS)? - a.lufs < voice_db + 2.0 { return None; }
    let mut q = m.clone();
    q.in_fade_end_ms = line - beat;
    clear_line(&mut q, Window { start_ms: (line - 8 * beat).max(m.in_delay_ms), end_ms: line + 2 * beat }, -7.0, -4.0);
    // A long verse over a returning bass drop needs the space for
    // more than one line. Keep the pulse right up to the swap.
    let end = m.in_start_ms as f64 + m.in_song_ms(swap.at_ms as f64);
    let (window, db) = if swap.at_ms >= line + 32 * beat && moves::no_drums(b, first as f64, end)
        && backing(ear::BASS)? >= a.lufs - 2.0 {
        let window = Window { start_ms: line - beat, end_ms: line + 6 * beat };
        q.out_eq.as_mut()?.low = Some(BandMove { window, db: -6.0 });
        (Window { start_ms: swap.at_ms - 14 * beat, end_ms: swap.at_ms }, 3.0)
    } else {
        (Window { start_ms: line + 2 * beat, end_ms: line + 10 * beat }, 2.0)
    };
    q.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db });
    q.reason += ", lifting the first word over the backing";
    Some(q)
}

/// A hold chosen during the guitar pickup can silence the first sung
/// words even after the old singer has stopped. Leave both clocks in place.
fn uncover_line(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap) -> Option<TransitionPlan> {
    let hold = m.held_back.filter(|h| h.part == Part::Voice)?;
    let first = b.vocal_start_ms;
    if m.out_unsung_from_ms.is_some() || m.noise.is_some() || m.out_eq.is_some_and(|eq| eq.low.is_some())
        || first <= m.in_start_ms || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let beat = (60_000.0 / b.intro_bpm / m.tempo_ratio).round() as i64;
    let line = m.wall_of_in_song((first - m.in_start_ms) as f64).round() as i64;
    if hold.from_ms < m.in_fade_end_ms || hold.from_ms > line + STEP || !(STEP..=4 * beat).contains(&(hold.at_ms - line))
        || line.abs_diff(swap.at_ms + swap.len_ms) > (2 * beat) as u64
        || line < m.in_fade_end_ms + 4 * beat || m.out_fade_end_ms < line + 2 * beat
        || a.vocal_end_ms > m.out_start_ms + m.out_heard_ms((line - 2 * beat) as f64).round() as i64
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(first) > (2 * beat) as u64 {
        return None;
    }
    let mut q = m.clone();
    clear_line(&mut q, Window { start_ms: line - 4 * beat, end_ms: line + beat }, -5.0, -2.5);
    let (old, heard) = (ear.hear(m), ear.hear(&q));
    let recovered = old.holes_s - heard.holes_s;
    if recovered < 0.0 || heard.voices_s > old.voices_s.max(0.6) + recovered.min(1.6)
        || heard.cut_s > old.cut_s || heard.dip_db < (old.dip_db - 2.0).min(-10.0) {
        return None;
    }
    q.reason = "beat-matched, the new lead after the last sung word".into();
    Some(q)
}

// The last pass can open the fader over the old kit. Prefer that
// full verse to a later entrance when the same beats still line up.
fn opens_on_time(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    if m.noise.is_none() { return false; }
    let mut opening = m.clone();
    super::open_verse(&mut opening, a, b, a.duration_ms);
    opening.in_fade_end_ms != m.in_fade_end_ms
}

/// If the new deck is running under a closed fader, its first line
/// can be over before the duck lets go. Move it by whole bars and
/// finish fading in the instrumental before the voice arrives.
fn wait_for_word(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let first = b.vocal_start_ms;
    if m.vocal_duck.is_none() || m.out_unsung_from_ms.is_some() || m.held_back.is_some()
        || m.out_eq.is_some_and(|eq| eq.low.is_some()) || !(60.0..=240.0).contains(&b.intro_bpm)
        || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms) {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let intro = first - m.in_start_ms;
    if (intro as f64) < 2.0 * bar || moves::lead_from(b, m.in_start_ms)?.abs_diff(first) > (3 * STEP) as u64
        || m.wall_of_in_song(intro as f64) > (m.in_fade_start_ms - 4 * STEP) as f64 { return None; }
    // A bare voice at the swap would leave the groove without a bass.
    let bass = super::Levels { start: 0, data: b.head.as_ref()?.part(ear::BASS) };
    if bass.db(first, (bar / STEP as f64).round() as i64)? < b.lufs - 18.0 { return None; }
    let free = swap.at_ms + swap.len_ms;
    let bars = ((m.in_song_ms(free as f64) - intro as f64) / bar).round();
    let span = (bar / m.tempo_ratio).round() as i64;
    let fade = ((intro as f64 / m.tempo_ratio).round() as i64 - STEP).min(4 * span);
    if fade < STEP || opens_on_time(m, a, b) { return None; }
    let old = ear.hear(m);
    for n in [bars, bars - 1.0, bars - 2.0] {
        if n < 1.0 { break; }
        let delay = m.wall_of_in_song(n * bar).round() as i64;
        if delay + fade >= m.out_fade_end_ms { continue; }
        let mut q = m.clone();
        if !place_pickup(&mut q, a, b, free, delay, fade, max_change) { continue; }
        let line = q.wall_of_in_song(intro as f64).round() as i64;
        let out = q.out_start_ms + q.out_heard_ms(line as f64).round() as i64;
        if line <= q.in_fade_end_ms || line + STEP > q.out_fade_end_ms || out < a.vocal_end_ms + STEP { continue; }
        if m.in_fade_start_ms > q.in_delay_ms && line - m.in_fade_start_ms >= 2 * span {
            q.in_fade_start_ms = m.in_fade_start_ms;
            q.in_fade_end_ms = line - STEP;
        }
        let window = Window { start_ms: line - span, end_ms: (line + span / 4).min(q.out_fade_end_ms) };
        clear_line(&mut q, window, -4.0, -2.0);
        let heard = ear.hear(&q);
        if heard.voices_s > old.voices_s.max(0.6) || heard.cut_s > old.cut_s || heard.holes_s > old.holes_s
            || heard.dip_db < (old.dip_db - 2.0).min(-10.0) { continue; }
        q.reason = "beat-matched, the pickup leads the first word into the swap".into();
        return Some(q);
    }
    None
}

/// When an isolated vocal effect rings after the last drum, keep
/// the band leading into the first sung downbeat. Let the effect
/// fade under the pickup so the new voice can come in on time.
fn after_echo(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let hold = m.held_back.filter(|h| h.part == Part::Voice)?;
    let voice = b.vocal_start_ms;
    if m.out_glide?.window.end_ms > m.in_delay_ms || m.out_unsung_from_ms.is_some() || m.noise.is_some()
        || m.out_eq.is_some() || m.vocal_duck.is_some() || m.fader_ride.is_some() || m.highs_in.is_some()
        || !a.vocals.is_empty() || a.exit_ms <= m.out_start_ms || a.stop_ms > 0 || a.gap_ms > 0
        || b.drop_ms <= m.in_start_ms || voice < m.in_start_ms || m.out_tail.is_some()
        || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let last = a.outro_beats.iter().rev().find(|x| x.sure)?.at_ms;
    let exit = m.wall_of_out_song((a.exit_ms - m.out_start_ms) as f64).round() as i64;
    let from = m.wall_of_in_song((voice - m.in_start_ms) as f64).round() as i64;
    if a.vocal_end_ms.abs_diff(a.exit_ms) > STEP as u64 || last.abs_diff(a.exit_ms) > (2 * beat) as u64
        || voice.abs_diff(b.drop_ms) > (2 * beat) as u64 || !(hold.from_ms..hold.at_ms).contains(&from)
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(voice) > (2 * beat) as u64
        || moves::sings_over(a, a.tail.as_ref(), true, (a.exit_ms + 8 * beat) as f64, moves::LEAD_UNDER_DB)?
        || moves::drums_on(a, (a.exit_ms + 2 * beat) as f64, (a.exit_ms + 6 * beat) as f64) {
        return None;
    }
    let mut q = m.clone();
    let free = swap.at_ms + swap.len_ms;
    if from < exit + 2 * beat {
        let cue = b.intro_end_ms;
        let shift = (m.in_start_ms - cue) as f64 / bar;
        if cue < b.silence_start_ms || shift < 0.9 || (shift - shift.round()).abs() > 0.05
            || moves::lead_from(b, cue)?.abs_diff(voice) > (2 * beat) as u64 {
            return None;
        }
        q.in_start_ms = cue;
        if !place_pickup(&mut q, a, b, free, m.in_delay_ms, 4 * beat, max_change) || !(beat..=5 * beat).contains(&(free - q.in_fade_end_ms)) {
            return None;
        }
        q.bass_swap = Some(BassSwap { at_ms: q.in_fade_end_ms, len_ms: free - q.in_fade_end_ms, ..swap });
    }
    let line = q.wall_of_in_song((voice - q.in_start_ms) as f64).round() as i64;
    if !(4 * beat..=9 * beat).contains(&(line - exit)) || line + 2 * beat > q.out_fade_end_ms
        || exit - 4 * beat < q.in_fade_start_ms || exit < q.in_fade_end_ms {
        return None;
    }
    let rewound = q.in_start_ms < m.in_start_ms;
    q.out_fade_start_ms = if rewound { exit } else { line - 7 * beat };
    q.out_fade_end_ms = if rewound { line } else { line + 2 * beat };
    let window = if rewound {
        let lp = q.low_pass.as_mut()?;
        lp.start_ms = exit - beat;
        lp.end_ms = line - 2 * beat;
        lp.to_hz = 1_350.0;
        Window { start_ms: exit - 4 * beat, end_ms: exit + 2 * beat }
    } else {
        Window { start_ms: line - 7 * beat, end_ms: line - beat / 2 }
    };
    clear_line(&mut q, window, -5.0, -3.0);
    let (old, heard) = (ear.hear(m), ear.hear(&q));
    if heard.voices_s > old.voices_s.max(old.holes_s.min(1.6)) || heard.holes_s > old.holes_s
        || heard.cut_s > old.cut_s + (6 * beat) as f64 / 1000.0 || heard.dip_db < (old.dip_db - 2.0).min(-10.0) {
        return None;
    }
    q.reason = "beat-matched, the new lead after the last drum".into();
    Some(q)
}

/// During a long beat match the incoming deck can run for several bars
/// behind a closed fader. Move its entrance by whole bars and keep the
/// bass exchange on its beat. Leave isolated sounds and spoken tags alone.
fn after_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap) -> Option<TransitionPlan> {
    let speed = match m.out_glide {
        Some(g) if g.window.end_ms <= m.in_delay_ms && m.out_rates.is_empty() => g.to,
        None if !m.out_rates.is_empty() && !m.in_rates.is_empty() => 1.0,
        _ => return None,
    };
    if m.in_fade_start_ms < m.in_delay_ms + LATER_LEAST_MS || m.bend.is_some()
        || m.out_unsung_from_ms.is_some() || m.held_back.is_some_and(|h| h.part != Part::Voice)
        || m.in_start_ms > b.vocal_start_ms.max(b.silence_start_ms + STEP) {
        return None;
    }
    let first = moves::lead_from(b, m.in_start_ms)?;
    let timed = b.vocals.first().filter(|v| v.start_ms == b.vocal_start_ms);
    let tolerance = if timed.is_some() { 5 * STEP } else { 4 * STEP };
    if b.vocal_start_ms.abs_diff(first) > tolerance as u64 { return None; }
    // A deep ride and a mid cut together can bury a whole verse even
    // while the fader rises. Count only the part under both cuts.
    let up = match (m.fader_ride, m.vocal_duck) {
        (Some(r), Some(d)) if r.db < -6.0 && r.approach.is_none() =>
            m.in_fade_end_ms.min(r.window.start_ms).min(d.until_ms - d.release_ms).max(m.in_fade_start_ms),
        _ => m.in_fade_start_ms,
    };
    // Two bands already following a shared clock need a full phrase
    // under the outgoing drums. Don't trade it for a short vocal tag.
    if m.out_glide.is_none() && up == m.in_fade_start_ms && ((first - m.in_start_ms) as f64) < 3.0 * plan::bar_ms(b) {
        return None;
    }
    let silent = m.in_start_ms as f64 + m.in_song_ms(up as f64);
    let sung = b.head.as_ref()?.part(ear::VOICE)
        .get((first / STEP) as usize..(silent / STEP as f64) as usize)?;
    let rest = |v: &[u8]| v.iter().all(|&l| -0.5 * f32::from(l) < b.lufs - moves::LEAD_UNDER_DB);
    let through = first + (2.0 * plan::bar_ms(b)) as i64;
    let attacks = b.intro_beats.iter().filter(|x| (first - STEP..through).contains(&x.at_ms))
        .take(6).filter(|x| x.sure).count();
    // After a tempo glide the new kit must carry the words. A gap
    // in the measured voice can be a breath inside one timed line.
    let breath = m.out_glide.is_some() && sung.windows(4).any(rest);
    let joined = timed.is_some_and(|v| v.end_ms as f64 >= silent)
        && !moves::no_drums(b, b.vocal_start_ms as f64, b.vocal_start_ms as f64 + 2_000.0);
    if sung.len() < 8 || sung[..8].windows(4).any(rest) || attacks < 3
        || m.out_glide.is_some() && (attacks < 4 || !joined && (breath || moves::no_drums(b, first as f64, through as f64))) {
        return None;
    }

    // A half-time count still moves in whole bars on both grids.
    let bar = (plan::bar_ms(b) / m.tempo_ratio).max(plan::bar_ms(a) / speed);
    let free = swap.at_ms + swap.len_ms;
    // Keep an immediate vocal drop intact. To move a verse with rests,
    // give it a bar of intro and a bar of backing through the bass swap.
    if breath && (((b.vocal_start_ms - m.in_start_ms) as f64) < plan::bar_ms(b)
        || ((m.out_fade_end_ms - free) as f64) < bar) {
        return None;
    }
    // The filter ramp can end between beats. Pair from the nearest
    // attack, then check every beat that will sound together.
    let out = m.out_start_ms + m.out_song_ms(free as f64).round() as i64;
    let anchor = a.outro_beats.iter().filter(|x| x.sure && x.at_ms.abs_diff(out) as f64 <= bar / 6.0)
        .min_by_key(|x| x.at_ms.abs_diff(out)).map_or(free as f64, |x| m.wall_of_out_song((x.at_ms - m.out_start_ms) as f64));
    let at = m.in_delay_ms as f64 + (b.vocal_start_ms - m.in_start_ms) as f64 / m.tempo_ratio;
    let bars = ((free as f64 - at) / bar).round();
    let beats = warp::Kept::of(a, b);
    let before = ear.hear(m);
    let mut best = None;
    // Leave room for a long opening riff when it can ride two bars
    // of drums after the old vocal. A fade already in progress means
    // the voice should wait until the bass has changed hands.
    let lead = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms).max(0) as f64);
    let room = free as f64 - lead;
    let early = room > 4.0 * bar && at - m.in_delay_ms as f64 > 2.0 * bar
        && m.out_fade_start_ms as f64 > free as f64 + bar / 2.0
        && up > m.in_fade_start_ms && m.out_glide.is_some();
    let late = m.out_glide.is_some() && (m.out_fade_start_ms as f64 + bar / 2.0) < swap.at_ms as f64;
    let choices = if early { [bars - 2.0, bars - 1.0] } else { [bars, bars - 1.0] };
    for n in choices {
        let line = (at + n * bar).round() as i64;
        if n < 1.0 || line > m.out_fade_end_ms || line + ((bar / 2.0) as i64) < m.in_fade_start_ms { continue; }
        let mut q = m.clone();
        q.in_start_ms = m.in_start_ms.min((b.vocal_start_ms - STEP).max(0));
        let delay = line - ((b.vocal_start_ms - q.in_start_ms) as f64 / m.tempo_ratio).round() as i64;
        if delay > free || delay <= m.in_delay_ms { continue; }
        q.held_back = None;
        q.vocal_duck = None;
        q.noise = None;
        // Get the guitar or drums up before the first word. Allow for
        // small differences between the beat grid and recorded attacks.
        let fade = (1.5 * bar).round() as i64;
        let locked = [0, -10, 10, -20, 20].into_iter().any(|offset| {
            q.in_delay_ms = delay + offset;
            q.in_fade_start_ms = if early { q.in_delay_ms } else { q.in_delay_ms.max(line - fade - plan::MIN_FADE_MS) };
            q.in_fade_end_ms = if early { line - (bar / 2.0).round() as i64 - plan::MIN_FADE_MS } else { (q.in_fade_start_ms + fade).min(line) };
            q.in_fade_end_ms = q.in_fade_end_ms.max(q.in_delay_ms + STEP);
            warp::entrance_holds(&q, &beats, anchor)
        });
        if !locked {
            // Voice on the last downbeat, bass on the following eighth.
            if q.in_start_ms != 0 || b.vocal_start_ms > STEP || ((free - delay) as f64 - bar / 8.0).abs() > bar / 16.0
                || !warp::last_downbeat(&q, &beats, free, bar / 4.0) { continue; }
            q.in_delay_ms = free;
            q.in_fade_start_ms = free;
            q.in_fade_end_ms = free + STEP;
            q.bass_swap = Some(BassSwap { at_ms: swap.at_ms + (bar / 8.0).round() as i64, ..swap });
        }
        let start_ms = q.in_fade_end_ms;
        if start_ms >= q.duration_ms || q.in_delay_ms > free { continue; }
        let end_ms = (start_ms + bar as i64).min(q.duration_ms);
        q.fader_ride = ((!early && n < bars) || start_ms - q.in_delay_ms <= STEP).then_some(FaderRide {
            outgoing: false, approach: None, window: Window { start_ms, end_ms }, db: -2.5,
        });
        // A break in the new vocal can expose the old riff again.
        // Leave the drums up and ease out the riff on the sung downbeat.
        if breath && locked && q.out_eq.is_none() && line >= bar as i64 && line < q.out_fade_end_ms {
            let window = Window { start_ms: line - bar as i64, end_ms: (line + (bar / 4.0) as i64).min(q.out_fade_end_ms) };
            clear_line(&mut q, window, -4.0, -2.0);
        }
        let after = ear.hear(&q);
        if after.voices_s * 1000.0 > bar / 2.0 || after.cut_s > before.cut_s || after.holes_s > before.holes_s { continue; }
        let cost = after.cost();
        if best.as_ref().is_none_or(|(other, _)| cost < *other) {
            q.reason = "beat-matched, the full opening line over the bass change".into();
            best = Some((cost, q));
            if late || early || breath { break; }
        }
    }
    best.map(|(_, q)| q)
}

pub(super) const NUDGES_MS: [i64; 9] = [0, -5, 5, -10, 10, -15, 15, -20, 20];

/// Anchor on an actual hit. A filter may finish between two eighth
/// notes, where rounding either side independently can pair the wrong beats.
pub(super) fn pickup_anchor(q: &TransitionPlan, beats: &warp::Kept, at: i64, delay: i64) -> Option<f64> {
    beats.out.iter()
        .map(|x| q.wall_of_out_song((x.at_ms - q.out_start_ms) as f64))
        .filter(|&t| t >= delay as f64 && t <= q.out_fade_end_ms as f64)
        .min_by_key(|&t| (t.round() as i64).abs_diff(at))
}

pub(super) fn place_pickup(q: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, delay: i64, fade: i64, max_change: f64) -> bool {
    let beats = warp::Kept::of(a, b);
    let anchor = pickup_anchor(q, &beats, at, delay);
    let floor = q.in_delay_ms;
    let place = |m: &mut TransitionPlan, start| {
        m.in_delay_ms = start;
        m.in_fade_start_ms = start;
        m.in_fade_end_ms = start + fade;
    };
    let Some(anchor) = anchor else {
        // Only cross an unmeasured sustain when both kits have stopped.
        if delay < floor || delay + fade > q.duration_ms { return false; }
        place(q, delay);
        let from = q.out_start_ms as f64 + q.out_heard_ms(delay as f64);
        let to = q.in_start_ms as f64 + q.in_song_ms(q.out_heard_until_ms());
        return beats.out.last().is_some_and(|x| (x.at_ms as f64) < from)
            && a.tail.as_ref().is_some_and(|e| !e.part(ear::DRUMS).is_empty())
            && !moves::drums_on(a, from, plan::faded_out(q).1)
            && moves::no_drums(b, q.in_start_ms as f64, to);
    };
    if beats.inc.is_empty() { return false; }
    for offset in NUDGES_MS {
        let start = delay + offset;
        if start < floor || start + fade > q.duration_ms { continue; }
        place(q, start);
        if warp::entrance_holds(q, &beats, anchor) { return true; }
    }

    // Moving a live pickup can change which beats drift. Follow the
    // recorded hits again at the tempo the old deck actually reaches.
    if delay < floor || delay + fade > q.duration_ms { return false; }
    place(q, delay);
    let followed = q.out_glide.is_some() || !q.in_rates.is_empty();
    if !followed || warp::follow_met(q, b, &beats, anchor, max_change).is_err() {
        warp::settle(q, a, b, max_change);
    }
    let start = q.in_delay_ms;
    if start < floor || start > at || start + fade > q.duration_ms
        || q.in_start_ms > b.silence_start_ms + plan::MAX_SKIP_MS {
        return false;
    }
    place(q, start);
    warp::entrance_holds(q, &beats, anchor)
}

/// Sometimes the incoming drop comes several bars before the bass
/// exchange. Holding its deck down through that gap buries the first
/// line. Move the whole intro so that the drop lands on the exchange.
pub(super) fn line_at_drop(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_duration: i64, max_change: f64) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    let hit = m.noise?.window.end_ms;
    let swap = m.bass_swap?;
    let free = swap.at_ms + swap.len_ms;
    if ride.db >= -6.0 || ride.approach.is_some() || m.out_glide.is_some() || m.roll.is_some()
        || m.out_eq.is_some_and(|eq| eq.low.is_some()) || m.in_low_pass.is_some() || m.in_high_pass.is_some() {
        return None;
    }
    let bar = plan::bar_ms(b);
    let span = (bar / m.tempo_ratio).round() as i64;
    let when = |m: &TransitionPlan, at| m.wall_of_in_song((at - m.in_start_ms) as f64).round() as i64;
    let line = when(m, b.vocal_start_ms);
    if !(0..=span / 4).contains(&(hit - line)) || hit.abs_diff(when(m, b.drop_ms)) > (span / 8) as u64
        || ride.window.end_ms < line + span || swap.at_ms < hit + span || m.in_fade_end_ms > hit - span
        || free + span > m.out_fade_end_ms || a.vocal_end_ms as f64 > m.out_start_ms as f64 + m.out_heard_ms((hit - span) as f64) {
        return None;
    }

    let bars = ((m.in_start_ms as f64 + m.in_song_ms(free as f64) - b.drop_ms as f64) / bar).round();
    let shift = bars * bar;
    let mut q = m.clone();
    q.in_start_ms = b.silence_start_ms.max(m.in_start_ms - shift.round() as i64);
    let delay = m.wall_of_in_song(shift + (q.in_start_ms - m.in_start_ms) as f64).round() as i64;
    let fade = (span * 5 / 2).min(m.in_fade_end_ms - m.in_delay_ms);
    if !place_pickup(&mut q, a, b, free, delay, fade, max_change) {
        // A live outro can slow down after the two clocks part. Only
        // fade it sooner if a full phrase still holds after the drop.
        let end = free + 4 * span;
        let out = m.out_start_ms as f64 + m.out_heard_ms(end as f64);
        let duration = if out_duration > 0 { out_duration } else { a.duration_ms };
        if m.bend.is_some() || m.in_key.is_some() || m.out_rates.is_empty() || end >= m.out_fade_end_ms
            || end <= m.out_fade_start_ms + span || m.high_pass?.end_ms > end || m.low_pass?.start_ms >= end
            || plan::Ending::of(a, duration).skipped(out) > plan::MAX_SKIP_MS as f64 {
            return None;
        }
        q.duration_ms = end;
        q.out_fade_end_ms = end;
        q.low_pass.as_mut()?.end_ms = m.low_pass?.end_ms.min(end);
        q.in_delay_ms = m.in_delay_ms;
        if !place_pickup(&mut q, a, b, free, delay, fade, max_change) { return None; }
    }
    let voice = when(&q, b.vocal_start_ms);
    if when(&q, b.drop_ms).abs_diff(free) > (span / 8) as u64 || voice < q.in_fade_end_ms + span { return None; }
    let window = Window { start_ms: voice - span, end_ms: (voice + 2 * span).min(q.out_fade_end_ms) };
    clear_line(&mut q, window, -5.0, -2.0);
    let ear = ear::Ear::of(a, b)?;
    let heard = ear.hear(&q);
    let before = ear.hear(m);
    if heard.voices_s > before.voices_s || heard.cut_s > before.cut_s { return None; }
    q.reason = "beat-matched, the new voice and bass together on the drop".into();
    Some(q)
}

/// If the last drum bar can take the drop without cutting any more
/// music, open_verse already plays the whole line on the original clock.
fn keep_riser(m: &TransitionPlan, a: &TrackAnalysis, free: i64) -> bool {
    let out = |t| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    m.noise.is_some() && m.high_pass.is_some() && m.low_pass.is_some() && m.out_unsung_from_ms.is_none()
        && a.vocal_end_ms as f64 + 1_000.0 <= out(m.in_delay_ms)
        && plan::Ending::of(a, a.duration_ms).skipped(out(free)) <= plan::MAX_SKIP_MS as f64
}

/// The old drums stop just as the new ones arrive. Moving the verse
/// back would leave a hole before the drop. Keep the two clocks locked
/// and make room for the first word on the outgoing deck instead.
fn before_kick(m: &TransitionPlan, a: &TrackAnalysis, first: i64, span: i64) -> Option<TransitionPlan> {
    let line = m.wall_of_in_song((first - m.in_start_ms) as f64).round() as i64;
    let beat = span / 4;
    if m.held_back.is_some() || m.vocal_duck.is_some() || m.noise.is_some()
        || line <= m.in_fade_start_ms + beat.max(STEP) || line + STEP >= m.in_fade_end_ms
        || line + beat > m.out_fade_start_ms || m.out_sung((line + beat) as f64) {
        return None;
    }
    // The prepared backing can begin a fraction of a beat after the
    // pickup. Only open early over a measured rest in the old vocal.
    if m.out_sung(line as f64) {
        let data = a.tail.as_ref()?.part(ear::VOICE);
        let voice = super::Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
        let at = m.out_start_ms + m.out_heard_ms(line as f64).round() as i64;
        if voice.db(at, (beat + STEP - 1) / STEP)? > a.lufs - 12.0 { return None; }
    }
    let mut q = m.clone();
    q.in_fade_end_ms = line - STEP;
    clear_line(&mut q, Window { start_ms: (line - span).max(0), end_ms: line + beat }, -4.0, -2.0);
    q.reason = "beat-matched, the verse over the last drums before the drop".into();
    Some(q)
}

/// The new deck may start its verse under several bars
/// of fade and a deep gain cut. Move the pickup, keeping the old kit
/// in charge until the original bass exchange.
fn over_groove(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    let free = swap.at_ms + swap.len_ms;
    let bar = if (60.0..=240.0).contains(&b.intro_bpm) { 240_000.0 / b.intro_bpm } else { plan::bar_ms(b) };
    let span = (bar / m.tempo_ratio).round() as i64;
    // With a long instrumental and a full phrase after the swap,
    // a midrange cut can mask the first line even on a shallower ride.
    let long = (b.vocal_start_ms - b.silence_start_ms) as f64 >= 5.0 * bar
        && (b.drop_ms - b.vocal_start_ms) as f64 <= 8.5 * bar && m.out_fade_end_ms - swap.at_ms >= 4 * span;
    let limit = if long { -2.5 } else { -5.0 };
    if m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms)
        || m.held_back.is_some_and(|h| h.part != Part::Voice) || ride.db > limit || ride.approach.is_some()
        || m.in_start_ms > b.vocal_start_ms.max(b.silence_start_ms + 3 * STEP)
        || m.out_eq.is_some_and(|eq| eq.low.is_some())
        || m.out_glide.is_none() && (m.held_back.is_some() && b.vocal_start_ms < m.in_start_ms + 2_000
            || !long && ride.db > -6.0 && m.in_fade_start_ms < m.in_delay_ms + 2_000) {
        return None;
    }
    let first = b.vocal_start_ms.max(m.in_start_ms).max(b.silence_start_ms);
    let voice = moves::lead_from(b, m.in_start_ms)?;
    let song = |t| m.in_start_ms as f64 + m.in_song_ms(t as f64);
    let bars = ((song(free) - first as f64) / bar).round();
    let lead_in = first - m.in_start_ms >= 2 * STEP;
    let open = m.held_back.map_or(m.in_fade_end_ms, |h| h.at_ms.max(m.in_fade_end_ms));
    let under_fader = song(open) >= first.max(voice) as f64 + 1_500.0;
    if span < STEP || bars < 2.0 || bars < 3.0 && (!lead_in || m.in_fade_end_ms < m.in_delay_ms + 2 * span)
        || !(under_fader || long && bars >= 4.0 && lead_in) {
        return None;
    }
    // A light ride alone can leave a clean instrumental as it is.
    if ride.db > -5.0 && !under_fader && m.out_glide.is_none() && m.noise.is_none() && b.drop_ms <= first { return None; }
    let from = if m.held_back.is_some() && voice + 5 * STEP < first { first } else { voice };
    let levels = b.head.as_ref()?.part(ear::VOICE).get((from / STEP) as usize..)?;
    let sung = levels.iter().take(16).filter(|&&v| -0.5 * f32::from(v) > b.lufs - moves::LEAD_UNDER_DB);
    if sung.count() < 8 { return None; }

    // If opening the fader alone will uncover the whole line, keep
    // the original timing. The riser can also be over a tail or a
    // solo too loud to leave the singer there.
    if let Some(noise) = m.noise {
        if opens_on_time(m, a, b)
            || m.out_glide.is_some() && ride.db > -5.0 && first - m.in_start_ms < 4 * bar as i64 && !under_fader { return None; }
        // A riser that announces the first word on the drop can
        // land both the voice and bass together on the next bar.
        if m.out_glide.is_none() && b.drop_ms > b.vocal_start_ms
            && b.drop_ms.abs_diff(b.vocal_start_ms) <= (span / 4) as u64
            && (song(noise.window.end_ms) - b.drop_ms as f64).abs() < bar / 8.0 { return None; }
    }

    // An opening call which comes round again at full level can
    // keep the original drop where the two clocks meet.
    if b.drop_ms > first && (song(free) - b.drop_ms as f64).abs() < bar / 6.0
        && b.vocal_start_ms < b.silence_start_ms + bar as i64
        && (ride.db > -6.0 || m.in_fade_start_ms > m.in_delay_ms + span) {
        return None;
    }
    // A prepared backing can lose the pulse altogether if the new
    // kick moves off the swap and both recordings have gone quiet.
    if m.out_unsung_from_ms.is_some() && m.out_glide.is_some() {
        let start = m.out_start_ms as f64 + m.out_heard_ms(free as f64);
        if first <= m.in_start_ms + STEP && voice > first + 2 * STEP { return None; }
        if (song(free) - b.drop_ms as f64).abs() < bar / 6.0 && moves::no_drums(b, first as f64, b.drop_ms as f64)
            && !moves::drums_on(a, start, plan::faded_out(m).1) {
            return before_kick(m, a, first, span);
        }
    }
    let old = ear.hear(m);
    // Prefer a two-bar introduction or the swap itself. A full
    // phrase or one beat-matched bar either side can fit a live kit.
    let advance = m.out_unsung_from_ms.and_then(|off| {
        let rest = m.wall_of_out_heard((off - m.out_start_ms) as f64);
        let earlier = ((free as f64 - rest) / span as f64 - 1.0).floor().min(bars - 1.0);
        (earlier > 2.0).then_some((earlier, false))
    });
    let choices = [(2.0, false), (0.0, false), (4.0, false), (4.0, true), (1.0, false), (-1.0, false)];
    for (before, keep_cue) in advance.into_iter().chain(choices) {
        let shift = (bars - before) * bar;
        if shift < bar || keep_cue && (first - m.in_start_ms > 2 * STEP || m.in_start_ms < b.silence_start_ms + STEP) {
            continue;
        }
        let mut q = m.clone();
        if !keep_cue {
            q.in_start_ms = b.silence_start_ms.max(m.in_start_ms - shift.round() as i64);
        }
        let offset = shift + (q.in_start_ms - m.in_start_ms) as f64;
        let delay = (m.wall_of_in_song(offset).round() as i64).max(m.in_delay_ms);
        let fade = (((first - q.in_start_ms) as f64 / q.tempo_ratio).round() as i64 - STEP).clamp(STEP, 2 * span);
        if delay > free || !place_pickup(&mut q, a, b, free, delay, fade, max_change) || q.in_start_ms > first { continue; }
        let line = (q.wall_of_in_song((first - q.in_start_ms) as f64).round() as i64).max(q.in_delay_ms);
        let up = q.out_start_ms as f64 + q.out_heard_ms(q.in_fade_end_ms as f64);
        // Without a later drop to anchor the two tempos, prefer
        // a clear line at the swap to chasing a live fill underneath it.
        let follows = before > 0.0 && b.drop_ms <= first && m.out_glide.is_none() && m.in_rates != q.in_rates;
        if (advance == Some((before, keep_cue)) || follows) && above_backing(a, b, up, first) != Some(true) { continue; }
        if line + STEP > q.out_fade_end_ms || line + STEP < q.in_fade_end_ms
            || m.out_unsung_from_ms.is_none() && (0..10).filter(|i| moves::sings_over(a, a.tail.as_ref(), true, up + (*i * STEP) as f64, 5.0) == Some(true)).count() >= 7 {
            continue;
        }
        let end_ms = (line + span * 2).min(q.out_fade_end_ms);
        let window = Window { start_ms: (line - span / 2).max(0), end_ms };
        clear_line(&mut q, window, -5.0, -2.5);
        let start_ms = q.in_fade_end_ms;
        if before > 0.0 && start_ms < end_ms {
            q.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms, end_ms }, db: -2.5 });
        }
        let heard = ear.hear(&q);
        if covered(&old, &heard) || heard.dip_db < old.dip_db.min(-12.0) - 2.0 { continue; }
        // Don't replace a short riser and a clean downbeat with a
        // scratch or sustained note that pushes the kick past the mix.
        // Restoring a missing bar of the pickup can put the first
        // word on the swap, with the recorded drop still to come.
        let restored = before == 0.0 && b.drop_ms > first && (m.in_start_ms - q.in_start_ms) as f64 >= bar / 2.0;
        if before <= 0.0 && !restored && m.noise.is_some() && q.out_fade_end_ms <= free + 2 * span + STEP {
            return None;
        }
        if let Some(clear) = release_riff(&q, a, b, ear, &old, line, span / 4) { return Some(clear); }
        q.reason = "beat-matched, the new verse over the last bars of the old groove".into();
        return Some(q);
    }
    None
}

/// When the old singer has already left, don't stretch a bare
/// instrumental to the swap. Wait if its riff would mask the new voice.
fn above_backing(a: &TrackAnalysis, b: &TrackAnalysis, out: f64, first: i64) -> Option<bool> {
    let tail = a.tail.as_ref()?;
    let level = |data: &[u8]| {
        let start = (a.duration_ms - data.len() as i64 * STEP).max(0);
        Some(super::Levels { start, data }.db(out.round() as i64, 3_000 / STEP)? - a.lufs)
    };
    let backing = level(&tail.highs)?.max(level(tail.part(ear::BAND))?);
    let voice = super::Levels { start: 0, data: b.head.as_ref()?.part(ear::VOICE) };
    Some(voice.db(first, 3_000 / STEP)? - b.lufs + 1.0 >= backing)
}

/// Over a short exchange, a duck or a stem hold can remove the
/// entire pickup. Start it on the last accent with the fader open
/// for the first word. Count the record's own bars, even at half time.
fn after_accent(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let free = swap.at_ms + swap.len_ms;
    let first = b.vocal_start_ms;
    let gap = first - m.in_start_ms;
    if gap < STEP || m.out_unsung_from_ms.is_some() || m.out_eq.is_some() || m.noise.is_some() || m.highs_in.is_some()
        || m.fader_ride.is_some_and(|x| x.db < 0.0) || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms)
        || !(60.0..=240.0).contains(&b.intro_bpm) {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let span = (bar / m.tempo_ratio).round() as i64;
    let bars = (m.in_song_ms(free as f64) / bar).round() as i64;
    if !(1..=4).contains(&bars) || m.out_fade_start_ms.abs_diff(free) > span as u64 / 2
        || !(span..=5 * span).contains(&(m.out_fade_end_ms - free)) {
        return None;
    }

    let (cue, count) = if let Some(h) = m.held_back {
        if h.part != Part::Voice || h.from_ms > m.in_delay_ms + STEP || h.at_ms < free + span
            || gap > span / 2 || first > b.silence_start_ms + bar as i64 || moves::first_lead(b)?.abs_diff(first) > 800 {
            return None;
        }
        (b.silence_start_ms, bars)
    } else {
        let duck = m.vocal_duck?;
        if m.in_delay_ms > 0 || duck.until_ms.abs_diff(free) > STEP as u64 || m.bend.is_none() || m.out_tail.is_none() {
            return None;
        }
        if first.abs_diff(b.drop_ms) <= 400 && m.in_fade_end_ms <= free && gap > 2 * bar as i64 {
            (m.in_start_ms, 1)
        } else if gap < bar as i64 && m.in_fade_end_ms < free && moves::first_lead(b)?.abs_diff(first) < 800 {
            ((m.in_start_ms - STEP).max(b.silence_start_ms), bars)
        } else {
            return None;
        }
    };
    let shift = count as f64 * bar;
    let delay = m.wall_of_in_song(shift + (cue - m.in_start_ms) as f64).round() as i64;
    let line = m.wall_of_in_song(shift + gap as f64).round() as i64;
    let fade = (line - delay - STEP).max(STEP);
    if line > m.out_fade_end_ms - STEP || delay > free + span { return None; }
    let mut q = m.clone();
    q.in_start_ms = cue;
    if !place_pickup(&mut q, a, b, free.max(delay), delay, fade, max_change) {
        let beats = warp::Kept::of(a, b);
        // A trailing hit dropped by the steady-tempo fit can still
        // clash with the pickup. Require the actual final attack.
        if a.outro_beats.iter().rev().find(|x| x.sure) != beats.out.iter().rev().find(|x| x.sure) {
            return None;
        }
        q = m.clone();
        q.in_start_ms = cue;
        let hit = (0..=12).flat_map(|i| [i, -i]).any(|i| {
            let start = delay + i * 5;
            if start < m.in_delay_ms || start + fade > m.duration_ms { return false; }
            q.in_delay_ms = start;
            q.in_fade_start_ms = start;
            q.in_fade_end_ms = start + fade;
            warp::last_hits(&q, &beats)
        });
        if !hit { return None; }
    }
    let line = q.wall_of_in_song((first - q.in_start_ms) as f64).round() as i64;
    if line < q.in_fade_end_ms || line > q.out_fade_end_ms - STEP { return None; }
    if q.in_delay_ms > swap.at_ms {
        let at_ms = q.in_delay_ms + STEP;
        q.bass_swap = Some(BassSwap { at_ms, len_ms: (free - at_ms).max(STEP), ..swap });
    }
    let start_ms = (line - span / 2).max(0);
    let end_ms = (line + span * 2).min(q.out_fade_end_ms);
    clear_line(&mut q, Window { start_ms, end_ms }, -5.0, -2.5);
    let (old, new) = (ear.hear(m), ear.hear(&q));
    // A held shout can sound over the fading answer only if it fills
    // a longer stretch of exposed backing.
    let answers = m.held_back.is_some() && line + STEP >= m.out_fade_start_ms && new.voices_s <= (old.holes_s - new.holes_s).min(2.5);
    if new.holes_s > old.holes_s || new.voices_s > old.voices_s.max(0.6) && !answers { return None; }
    if let Some(reply) = last_refrain(&q, a, b, span / 4) { return Some(reply); }
    q.reason = "beat-matched, the new singer answers the last accent".into();
    Some(q)
}

/// If a vocal hold would silence the opening, play the pickup later
/// instead. Count whole bars on the incoming record, then check the
/// actual beats where the two decks will meet.
fn repeat_pickup(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let hold = m.held_back.filter(|h| h.part == Part::Voice)?;
    let first = b.vocal_start_ms - m.in_start_ms;
    if first < 2 * STEP || !(60.0..=240.0).contains(&b.intro_bpm)
        || m.in_song_ms(hold.from_ms as f64) > (first + STEP) as f64 {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let bars = ((m.in_song_ms(hold.at_ms as f64) - first as f64) / bar).round() as i64;
    if !(1..=12).contains(&bars) { return None; }
    let free = swap.at_ms + swap.len_ms;
    // Keep a full eight-bar run-up into the drop. When only
    // a fraction of a bar is held after the bass has changed hands,
    // a faint backing part isn't a reason to move the whole song.
    if (first as f64 / bar).round() >= 8.0 && hold.from_ms <= m.in_delay_ms + STEP && b.drop_ms > m.in_start_ms
        && b.drop_ms.abs_diff(b.vocal_start_ms) <= (2 * STEP) as u64
        && (m.in_song_ms(free as f64) - (b.drop_ms - m.in_start_ms) as f64).abs() <= bar / 4.0 {
        return None;
    }
    if hold.from_ms >= free && m.in_song_ms(hold.at_ms as f64) - m.in_song_ms(hold.from_ms as f64) < bar
        && !(hold.from_ms..hold.at_ms).step_by(STEP as usize).any(|t| {
            let at = m.in_start_ms as f64 + m.in_song_ms(t as f64);
            moves::sings_over(b, b.head.as_ref(), false, at, 9.0) == Some(true)
        }) {
        return None;
    }
    let old = ear.hear(m);
    // Prefer the bar nearest the release. A final word can run long,
    // or the last clean drum hit can fall a bar earlier.
    for count in [bars, bars + 1, bars - 1] {
        if count == 0 { continue; }
        let shift = count as f64 * bar;
        let delay = m.wall_of_in_song(shift).round() as i64;
        let line = m.wall_of_in_song(shift + first as f64).round() as i64;
        let fade = (m.in_fade_end_ms - m.in_fade_start_ms).min(line - delay - STEP).min(m.duration_ms - delay);
        if fade < STEP || delay + STEP >= m.out_fade_end_ms { continue; }
        let mut q = m.clone();
        if !place_pickup(&mut q, a, b, free.max(delay + STEP), delay, fade, max_change) { continue; }
        let at = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64).round() as i64;
        // A prepared backing leaves room for a reply only after
        // the old vocal has actually dropped out on its own clock.
        if at < q.in_fade_end_ms || q.in_delay_ms + STEP >= q.out_fade_end_ms || at > q.out_fade_end_ms + bar.round() as i64
            || q.out_unsung_from_ms.is_some() && q.out_sung(at as f64) {
            continue;
        }
        if q.in_delay_ms + STEP > swap.at_ms {
            let at_ms = q.in_fade_end_ms.min(q.out_fade_end_ms - STEP);
            q.bass_swap = Some(BassSwap { at_ms, len_ms: (free - at_ms).max(STEP), ..swap });
        }
        q.held_back = None;
        q.highs_in = None;
        q.noise = None;
        q.fader_ride = q.fader_ride.filter(|r| r.db > 0.0 && r.window.end_ms > q.in_delay_ms);
        let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
        if count < bars && b.intro_end_ms.abs_diff(b.vocal_start_ms) <= 1_000 && q.in_delay_ms > free {
            if let Some(reply) = last_refrain(&q, a, b, beat) { return Some(reply); }
            // The first downbeat now arrives after the original swap.
            // Land the bass there and give the last snare two beats to ring.
            let hit = q.wall_of_in_song((b.intro_end_ms - q.in_start_ms) as f64).round() as i64;
            if hit + 2 * beat > q.out_fade_end_ms || hit - 3 * beat <= q.in_delay_ms { continue; }
            q.out_fade_start_ms = hit - 3 * beat;
            q.out_fade_end_ms = hit + 2 * beat;
            q.bass_swap = Some(BassSwap { at_ms: hit - beat / 2, len_ms: beat / 2, ..swap });
            if let Some(lp) = &mut q.low_pass {
                lp.start_ms = q.out_fade_start_ms;
                lp.end_ms = hit;
            }
        }
        if count > bars && at >= q.out_fade_end_ms {
            q.out_fade_start_ms = q.out_fade_start_ms.max(q.out_fade_end_ms - 8 * beat);
        }
        // A long instrumental lead-in may have been running under a
        // closed fader for a whole phrase. Keep the original entrance
        // while clearing the first word on the shifted clock.
        if m.in_delay_ms > 0 && m.in_fade_start_ms > q.in_delay_ms + 16 * beat && m.in_fade_start_ms + beat < at {
            q.in_fade_start_ms = m.in_fade_start_ms;
            q.in_fade_end_ms = m.in_fade_end_ms.min(at - beat);
        }

        if let Some(clear) = release_riff(&q, a, b, ear, &old, at, beat) { return Some(clear); }
        // An instrumental pickup can still come up in stages when
        // the riser ends before the singer. Give the riff some room
        // and ease it out by the time the bass changes hands.
        if let Some(ride) = m.fader_ride.filter(|r| r.db <= -7.0 && r.approach.is_none()
            && r.window.end_ms == swap.at_ms && r.window.end_ms < at && swap.at_ms >= q.in_delay_ms + 4 * beat
            && m.noise.is_some() && m.high_pass.is_some() && m.out_eq.is_none() && m.vocal_duck.is_none()) {
            let start_ms = (q.in_delay_ms - 2 * beat).max(0);
            let end_ms = (q.in_delay_ms + 8 * beat).min(q.out_fade_end_ms);
            clear_line(&mut q, Window { start_ms, end_ms }, -4.0, -3.0);
            q.in_fade_end_ms = (at - beat).min(swap.at_ms);
            q.fader_ride = Some(FaderRide { db: -3.0, ..ride });
        }

        let new = ear.hear(&q);
        if new.voices_s > old.voices_s.max(0.8) || new.cut_s > old.cut_s.max(0.8) || new.holes_s > old.holes_s
            || new.dip_db < (old.dip_db - 2.0).min(-10.0) || new.no_bass_s > old.no_bass_s + 5.0 {
            continue;
        }
        q.reason = "beat-matched, a full pickup into the first line".into();
        return Some(q);
    }
    None
}

/// Let a loud closing riff ring out behind the first word. The
/// reverb send closes before the change, leaving the new kick dry.
fn release_riff(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, old: &ear::Heard, line: i64, beat: i64) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    let out = |t| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    let at = out(line);
    if line < m.in_delay_ms + 4 * beat || line < 6 * beat || line + 2 * beat >= m.out_fade_end_ms
        || m.out_eq.is_some_and(|x| x.low.is_some()) || m.vocal_duck.is_some()
        || m.out_unsung_from_ms.is_none_or(|t| t as f64 > at) && a.vocal_end_ms as f64 > out(line + beat)
        || m.out_tail.is_none() && plan::Ending::of(a, a.duration_ms).skipped(out(line + 2 * beat)) > plan::MAX_SKIP_MS as f64 {
        return None;
    }
    let data = a.tail.as_ref()?.part(ear::BAND);
    let band = super::Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
    let loud = band.db(at as i64 - beat, 2 * beat / STEP)? >= a.lufs - 7.0
        && !above_backing(a, b, at - beat as f64, b.vocal_start_ms)?;
    let competing_drums = m.out_unsung_from_ms.is_some_and(|off| off as f64 <= at)
        && moves::drums_on(a, at, out(line + 2 * beat))
        && !moves::no_drums(b, b.vocal_start_ms as f64, (b.vocal_start_ms + 2 * beat) as f64);
    if !loud && !competing_drums { return None; }

    let mut q = m.clone();
    q.in_fade_end_ms = q.in_fade_end_ms.min(line - 2 * beat);
    q.out_fade_start_ms = line - 4 * beat;
    q.out_fade_end_ms = line + 2 * beat;
    // A swap that already landed on the beat before the pickup
    // leaves the new bass in place for the whole line.
    if swap.len_ms > beat || (swap.at_ms + swap.len_ms).abs_diff(line - beat) > STEP as u64 {
        q.bass_swap = Some(BassSwap { at_ms: line - beat, len_ms: beat, ..swap });
    }
    clear_line(&mut q, Window { start_ms: line - 5 * beat, end_ms: line + beat }, -4.0, -2.0);
    q.fader_ride = Some(FaderRide {
        outgoing: false, approach: None, window: Window { start_ms: line - 2 * beat, end_ms: (line + 7 * beat).min(m.duration_ms) }, db: 1.5,
    });
    q.reverb = Some(reflections(Window { start_ms: line - 6 * beat, end_ms: line - beat }, beat, -5.0, 3.8));
    let heard = ear.hear(&q);
    // A tail keeps the last notes audible below the new deck.
    let cut = if q.out_tail.is_some() { 2.0 } else { 0.8 };
    if heard.voices_s > old.voices_s.max(0.4) || heard.cut_s > old.cut_s.max(cut)
        || heard.holes_s > old.holes_s || heard.no_bass_s > old.no_bass_s + 1.0
        || heard.dip_db < (old.dip_db - 3.0).min(-8.0) { return None; }
    q.reason = "beat-matched, the closing riff rings into the first word".into();
    Some(q)
}

/// The drum tracker can stop before the last repeated line on a
/// studio fade. Count two more bars on the shared clock, provided
/// the old kit has died away and the line finishes there.
fn last_refrain(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    let first = b.vocal_start_ms - m.in_start_ms;
    let bar = 240_000.0 / b.intro_bpm;
    if a.exit_ms <= 0 || !a.vocals.is_empty() || a.stop_ms > 0 || a.gap_ms > 0
        || m.in_delay_ms <= 0 || m.vocal_duck.is_some() || m.high_pass.is_some()
        || first < (bar / 2.0) as i64 || first as f64 > bar || m.in_fade_end_ms > m.in_delay_ms + 4 * beat {
        return None;
    }
    let out = |t| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    let at = out(m.in_delay_ms);
    let exit = a.exit_ms as f64;
    let repeat = a.outro_bars.iter().filter(|x| (x.start_ms as f64) > exit).take(2);
    if (at - exit).abs() > 2.5 * bar || plan::fades_out(a, exit).is_none()
        || moves::sings_over(a, a.tail.as_ref(), true, exit, 9.0) != Some(true)
        || repeat.filter(|x| x.repeat4.is_some_and(|v| v >= 0.65) && x.pulse >= 0.5 && x.voice >= 0.5).count() < 2 { return None; }
    let mut q = m.clone();
    q.in_delay_ms = m.wall_of_in_song(2.0 * bar).round() as i64;
    let line = q.wall_of_in_song(first as f64).round() as i64;
    let end = line + 5 * beat;
    if line < 6 * beat || end as f64 > m.out_heard_until_ms() || line < q.in_delay_ms + beat
        || a.outro_beats.iter().any(|x| x.sure && x.at_ms as f64 >= out(q.in_delay_ms))
        || a.tail.as_ref()?.part(ear::DRUMS).is_empty() || moves::drums_on(a, out(q.in_delay_ms), out(end))
        || moves::sings_over(a, a.tail.as_ref(), true, out(line), 10.0) != Some(false) { return None; }
    q.in_fade_start_ms = q.in_delay_ms;
    q.in_fade_end_ms = line - beat / 2;
    q.bass_swap = Some(BassSwap { at_ms: q.in_delay_ms + beat / 2, len_ms: 2 * beat, ..swap });
    q.out_fade_start_ms = line - beat;
    q.out_fade_end_ms = end;
    if let Some(lp) = &mut q.low_pass {
        lp.start_ms = line - beat;
        lp.end_ms = line + 4 * beat;
    }
    clear_line(&mut q, Window { start_ms: line - 2 * beat, end_ms: line + 3 * beat }, -5.0, -2.5);
    q.reverb = Some(reflections(Window { start_ms: line - 6 * beat, end_ms: line - 2 * beat }, beat, -4.0, 3.5));
    // Ease a hot pickup in through the last syllable. A soft
    // introduction needs the full fader as soon as possible.
    let intro = super::Levels { start: 0, data: &b.head.as_ref()?.levels };
    if intro.db(m.in_start_ms, first / STEP).is_some_and(|db| b.lufs > -60.0 && db >= b.lufs - 1.0) {
        q.in_fade_end_ms = line;
        let window = Window { start_ms: line - 2 * beat, end_ms: line + 9 * beat };
        q.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -6.0 });
        let band = |db| Some(BandMove { window: Window { start_ms: line - 3 * beat, end_ms: line + 3 * beat }, db });
        q.in_eq = Some(DeckEq { low: None, mid: band(-3.0), high: band(-5.0) });
    }

    q.reason = "beat-matched, one last refrain into a quiet tail".into();
    Some(q)
}

/// A stop can close the fader in a fraction of a beat. If the band
/// rings on under the first line, let the chord recede into the room
/// instead. Keep a clean stop when a word lands on it.
pub(super) fn release_stop(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let end = m.out_fade_end_ms;
    if a.stop_ms <= 0 || m.kind != TransitionKind::BeatMatched || end - m.out_fade_start_ms >= plan::MIN_FADE_MS
        || m.in_fade_end_ms > end || b.vocal_start_ms <= m.in_start_ms || b.vocal_end_ms <= b.vocal_start_ms
        || m.reverb.is_some() || m.echo.is_some() || m.brake.is_some() || m.roll.is_some() || m.out_tail.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.out_unsung_from_ms.is_some() || m.opening.is_some()
        || !(60.0..=240.0).contains(&a.bpm) {
        return;
    }
    let out = |t: i64| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    let beat = (60_000.0 / a.bpm / m.out_ratio_at(end as f64)).round() as i64;
    let bar = beat * plan::bar_beats(a);
    let fade = end - 3 * beat / 2;
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    const DECAY_MS: i64 = 3_800;
    if end < bar || fade < m.in_heard_ms() || out(end).abs_diff(a.stop_ms) > STEP as u64
        || a.mixramp_end_ms < out(end + 2 * beat) || a.vocal_end_ms > out(fade)
        || (line - end as f64).abs() > bar as f64 || m.duration_ms - end < beat + DECAY_MS / 2 {
        return;
    }
    let send = Window { start_ms: end - bar, end_ms: end };
    m.out_fade_start_ms = fade;
    m.reverb = Some(reflections(send, beat, -5.0, DECAY_MS as f32 / 1000.0));
    m.takeover_ms = super::takeover(m, a, b);
    m.reason += ", let the last chord ring under the first line";
}

/// Close the send before the new attack. Sustain only the
/// reflections for a beat, with the old bass filtered out.
fn reflections(send: Window, beat: i64, wet_db: f32, decay_s: f32) -> crate::types::Reverb {
    crate::types::Reverb {
        send, wet_db, decay_s, freeze_ms: beat.min(600), low_cut_hz: 370.0,
        phrase_db: None, landing_db: None, fill_break: false,
    }
}

fn covered(old: &ear::Heard, heard: &ear::Heard) -> bool {
    heard.voices_s > old.voices_s.min(0.6) || heard.holes_s > old.holes_s
        || heard.cut_s + heard.voices_s > old.cut_s + old.voices_s
}

fn clear_line(m: &mut TransitionPlan, window: Window, mid: f32, high: f32) {
    m.noise = None;
    m.held_back = None;
    m.highs_in = None;
    m.vocal_duck = None;
    m.fader_ride = None;
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(mid), high: band(high) });
}

/// Keep a quiet pickup and the verse before the first kick. Aim for
/// the first word a bar or two before the bass change.
fn over_riff(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap, max_change: f64) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    let first = b.vocal_start_ms;
    if m.out_glide.is_some() || m.out_unsung_from_ms.is_some() || m.held_back.is_some()
        || ride.db >= 0.0 || ride.approach.is_some() || first < m.in_start_ms + plan::MIN_FADE_MS
        || b.drop_ms < first + 4_000 || m.in_fade_start_ms < m.in_delay_ms + LATER_LEAST_MS
        || m.out_eq.is_some_and(|eq| eq.low.is_some()) {
        return None;
    }
    let up = m.in_start_ms as f64 + m.in_song_ms(m.in_fade_start_ms as f64);
    if up < first as f64 + 1_500.0 || moves::first_lead(b)?.abs_diff(first) > (3 * STEP) as u64
        || !moves::no_drums(b, m.in_start_ms as f64, up) { return None; }

    let old_bar = plan::bar_ms(a);
    let mut bar = plan::bar_ms(b);
    if old_bar * m.tempo_ratio > 1.5 * bar { bar *= 2.0; }
    let song = m.in_start_ms as f64 + m.in_song_ms(swap.at_ms as f64 - 1.5 * old_bar);
    let n = ((song - first as f64) / bar).round();
    if n < 1.0 { return None; }

    let mut q = m.clone();
    q.in_start_ms = b.silence_start_ms;
    let delay = m.wall_of_in_song(n * bar + (q.in_start_ms - m.in_start_ms) as f64).round() as i64;
    let free = swap.at_ms + swap.len_ms;
    let line = (first - q.in_start_ms) as f64;
    let fade = ((line - STEP as f64).min(bar * 0.8) / q.tempo_ratio).round() as i64;
    if fade < 1_000 || !place_pickup(&mut q, a, b, free, delay, fade, max_change) { return None; }
    let enters = q.wall_of_in_song(line).round() as i64;
    if enters < q.in_fade_end_ms || enters > free || enters + STEP > q.out_fade_end_ms { return None; }
    let window = Window { start_ms: q.in_fade_end_ms - 700, end_ms: (enters + 2 * old_bar as i64).min(q.out_fade_end_ms) };
    clear_line(&mut q, window, -4.5, -1.5);
    if covered(&ear.hear(m), &ear.hear(&q)) { return None; }
    q.reason = "beat-matched, the pickup and verse over the outgoing beat".into();
    Some(q)
}

/// If the vocal starts on the first beat, bring up the fader in the
/// silence before that beat. Move the deck by whole bars on its clock.
fn pickup_on_one(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, ear: &ear::Ear, swap: BassSwap) -> Option<TransitionPlan> {
    let free = swap.at_ms + swap.len_ms;
    let deep = m.fader_ride.is_some_and(|r| r.db <= -6.0 && r.approach.is_none());
    if !(STEP..=3 * STEP).contains(&m.in_start_ms) || b.vocal_start_ms > STEP || b.silence_start_ms > 3 * STEP
        || m.held_back.is_some() || m.out_eq.is_some() || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms)
        || m.bend.is_some_and(|w| w.start_ms > m.in_fade_end_ms)
        || m.in_fade_start_ms < m.in_delay_ms + LATER_LEAST_MS && (!deep || m.in_fade_end_ms - m.in_delay_ms < 5_000) {
        return None;
    }
    let first = *b.intro_beats.first()?;
    if !first.sure || !first.downbeat || first.at_ms.abs_diff(m.in_start_ms) > STEP as u64
        || moves::first_lead(b)? > 4 * STEP {
        return None;
    }
    let voiced = (1..=8).filter(|i| {
        let t = (m.in_start_ms + i * STEP) as f64;
        moves::sings_over(b, b.head.as_ref(), false, t, moves::LEAD_UNDER_DB) == Some(true)
    });
    if voiced.count() < 6 { return None; }
    if keep_riser(m, a, free) { return None; }
    let out = |t| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    // Double-time: two incoming bars make one outgoing bar.
    let speed = m.out_glide.map_or(1.0, |g| g.to);
    let mut bar = plan::bar_ms(b);
    if plan::bar_ms(a) * m.tempo_ratio / speed > 1.5 * bar { bar *= 2.0; }
    let at = m.in_song_ms(free as f64);
    let bars = (at / bar).round();
    let overlap = if m.out_unsung_from_ms.is_some() { 2.0 } else if bars >= 3.0 { 1.0 } else { 0.0 };
    if bars < 2.0 || bars <= overlap || (bars * bar - at).abs() > bar / 6.0 { return None; }
    let mut q = m.clone();
    q.in_start_ms = (b.silence_start_ms - STEP).max(0);
    if first.at_ms < q.in_start_ms + STEP { return None; }
    let target = (bars - overlap) * bar + (q.in_start_ms - m.in_start_ms) as f64;
    let mut delay = m.wall_of_in_song(target).round() as i64;
    let place = |q: &mut TransitionPlan, time| {
        q.in_delay_ms = time;
        q.in_fade_start_ms = time;
        q.in_fade_end_ms = time + STEP;
    };
    place(&mut q, delay);
    let anchor = q.wall_of_in_song((first.at_ms - q.in_start_ms) as f64);
    if !warp::entrance_holds(&q, &warp::Kept::of(a, b), anchor) {
        if overlap == 0.0 {
            delay = warp::last_pair(m, a, b, q.in_start_ms, delay)?;
            place(&mut q, delay);
        } else if a.tail.as_ref()?.part(ear::DRUMS).is_empty()
            || a.outro_beats.last().is_none_or(|x| x.at_ms as f64 >= out(delay))
            || moves::drums_on(a, out(delay), plan::faded_out(m).1) {
            return None;
        }
    }
    if delay < m.in_delay_ms || delay + STEP >= m.duration_ms || delay > free { return None; }
    q.noise = None;
    q.highs_in = None;
    q.vocal_duck = None;
    q.fader_ride = None;
    if overlap > 0.0 {
        let span = (bar / m.tempo_ratio).round() as i64;
        let start_ms = delay + STEP;
        let end_ms = (delay + 2 * span).min(q.out_fade_end_ms);
        if end_ms <= start_ms || span <= STEP { return None; }
        let band = |db| Some(BandMove { window: Window { start_ms, end_ms }, db });
        q.out_eq = Some(DeckEq { low: None, mid: band(-5.0), high: band(-3.0) });
        let window = Window { start_ms, end_ms: (delay + span).min(q.duration_ms) };
        q.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -2.0 });
    }
    let old = ear.hear(m);
    let heard = ear.hear(&q);
    if heard.voices_s > old.voices_s || heard.holes_s > old.holes_s || heard.cut_s > old.cut_s { return None; }
    q.reason = "beat-matched, an opening vocal on the downbeat".into();
    Some(q)
}
