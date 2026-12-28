//! Protect the recorded syllables on either side of an unaligned cut.

use super::{Levels, Records, Room, STEP, TransitionPlan, VOICE, db, ear, step, takeover};

/// An exit can land in a short breath followed by a final line.
/// Keep the entire ending if the separated voice confirms the line
/// and a release. Move the whole transition so its two clocks agree.
pub(super) fn finish(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let a = r.a;
    let at = m.out_start_ms + m.in_delay_ms;
    let end = a.vocal_end_ms;
    let shift = end - at;
    if !(1_200..=12_000).contains(&shift) || m.bass_swap.is_none() || m.in_fade_end_ms - m.in_delay_ms > 100
        || a.gap_ms > 0
        || a.silence_end_ms < end || a.vocals.iter().any(|v| v.end_ms > end)
        || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some() { return None; }
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    let mut heard = 0;
    for t in (at..end).step_by(STEP as usize) {
        if voice.db(t, 1)? > a.lufs - 10.0 { heard += 1; }
    }
    if heard < 4 || (0..4).any(|i| voice.db(end + STEP * i, 1).is_none_or(|v| v > a.lufs - 10.0)) {
        return None;
    }
    // A saxophone can leak into the vocal stem. Require a sustained
    // voice close to the reported end. Silence alone can also mark
    // the end of an instrumental fade that already fits the next song.
    let mut run = 0;
    for i in 1..=12 {
        if voice.db(end - STEP * i, 1)? > a.lufs - 13.0 {
            run += 1;
            if run == 3 { break; }
        } else {
            run = 0;
        }
    }
    if run < 3 { return None; }

    // Allow a short tail between two exposed voices. A longer wait
    // can bring the following instrumental phrase into the handoff.
    let head = Levels::starting(r.b.head.as_ref()?.part(VOICE));
    let space = if voice.db(end, 2)? > a.lufs - 20.0 && head.db(m.in_start_ms, 3)? > r.b.lufs - 10.0 {
        3 * STEP
    } else { 0 };
    if m.out_start_ms + m.duration_ms + shift + space > room.out_dur.min(a.duration_ms)
        || end + space > a.silence_end_ms { return None; }
    let mut next = m.clone();
    next.out_start_ms += shift + space;
    next.takeover_ms = takeover(&next, a, r.b).or(m.takeover_ms);
    next.reason += ", waiting for the last line to resolve";
    Some(next)
}

/// The selected drum hit can fall partway through a vocal pickup.
/// Look back to the last breath. Rewind the cue and the deck delay by
/// exactly the same amount, so the drums still enter on the chosen hit.
pub(super) fn restore(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let cue = m.in_start_ms;
    if at < 3 * STEP || cue < b.silence_start_ms + 3 * STEP || m.bass_swap.is_none()
        || m.in_fade_end_ms - at > 100 || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some() { return None; }
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let up = |t| Some(voice.db(t, 1)? >= b.lufs - 12.0);
    // Require singing on both sides. A drum leaking into one vocal
    // block must not move the cue. Leave an ongoing line alone if
    // the beginning cannot fit under the old ending.
    let mut onset = cue / STEP * STEP;
    if !up(onset - STEP)? || !up(onset)? || !up(onset + STEP)? { return None; }
    while cue - onset <= at.min(2_000) {
        if !up(onset - STEP)? && !up(onset - 2 * STEP)? { break; }
        onset -= STEP;
    }
    let lead = cue - onset + 2 * STEP;
    let delay = at - lead;
    let exit = m.out_start_ms + at;
    if delay < 0 || lead > 2_000 || cue - lead < b.silence_start_ms || m.duration_ms - delay > room.max_len
        || a.vocal_end_ms > exit - lead || a.vocals.iter().any(|v| v.end_ms > exit - lead)
        || b.vocals.iter().any(|v| v.start_ms < onset && v.end_ms > cue) { return None; }
    let tail = a.tail.as_ref()?;
    let old = Levels::ending(a, tail.part(VOICE));
    let drums = Levels::ending(a, tail.part(ear::DRUMS));
    let incoming = Levels::starting(b.head.as_ref()?.part(ear::DRUMS));
    for t in (delay..at).step_by(STEP as usize) {
        if old.db(m.out_start_ms + t, 1)? > a.lufs - 15.0
            || drums.db(m.out_start_ms + t, 1)? > a.lufs - 12.0 && incoming.db(cue + t - at, 1)? > b.lufs - 12.0 {
            return None;
        }
    }

    let mut next = m.clone();
    next.in_start_ms -= lead;
    next.in_delay_ms = delay;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = delay + 2 * STEP;
    let measure = |p| {
        let [power, _, _, ..] = r.listen::<18>(p, at - 2_400)?;
        Some((step(&power), power.windows(3).map(db).fold(f64::NEG_INFINITY, f64::max)))
    };
    let (jump, peak) = measure(m)?;
    let (after, top) = measure(&next)?;
    if after > jump + 1.0 || top > peak + 1.5 { return None; }
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", starting at the breath before the hit";
    Some(next)
}

/// A sharp hit can be the end of a fill. Bring the fill up under the
/// fading record, keeping the hit, bass exchange and exit on their
/// original samples. Neither a second drum pattern nor a partial lyric
/// makes a safe pickup.
pub(super) fn fill(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let cue = m.in_start_ms;
    let lead = at.min(2_000).min(cue - b.silence_start_ms.max(0)) / STEP * STEP;
    if lead < 4 * STEP || m.duration_ms - (at - lead) > room.max_len || m.bass_swap.is_none()
        || m.in_fade_start_ms != at || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some() {
        return None;
    }
    let exit = m.out_start_ms + at;
    let head = Levels::intro(b)?;
    if head.db(cue, 4)? < b.lufs - 6.0 || head.db(cue - 3 * STEP, 3)? < b.lufs - 14.0
        || Levels::outro(a)?.db(exit - 4 * STEP, 4)? > a.lufs - 2.0 {
        return None;
    }
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let drums = Levels::ending(a, a.tail.as_ref()?.part(ear::DRUMS));
    let incoming = Levels::starting(b.head.as_ref()?.part(ear::DRUMS));
    for i in 1..=lead / STEP {
        if voice.db(cue - i * STEP, 1)? > b.lufs - 13.0
            || drums.db(exit - i * STEP, 1)? > a.lufs - 12.0 && incoming.db(cue - i * STEP, 1)? > b.lufs - 12.0 {
            return None;
        }
    }
    let mut next = m.clone();
    next.in_start_ms -= lead;
    next.in_delay_ms -= lead;
    next.in_fade_start_ms -= lead;
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", bringing up the fill before the hit";
    Some(next)
}

/// A sustained note may decay well before the annotated end of a
/// vocal fade. Wait for its release when another exposed singer is
/// about to enter. Do not follow a string of repeats into the fade.
pub(super) fn answer(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.out_start_ms + m.in_delay_ms;
    let cue = m.in_start_ms;
    if a.gap_ms > 0 || a.vocal_end_ms < at - 2 * STEP || m.bass_swap.is_none()
        || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some()
        || Levels::intro(b)?.db(cue, 4)? < b.lufs - 6.0
        || Levels::starting(b.head.as_ref()?.part(VOICE)).db(cue, 5)? < b.lufs - 10.0 {
        return None;
    }
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    if voice.db(at - 3 * STEP, 3)? < a.lufs - 12.0 || voice.db(at, 1)? < a.lufs - 16.0 {
        return None;
    }
    // Count adjacent blocks only. Check beyond the proposed shift
    // for a returning line before moving the entire exit.
    let mut last = None;
    let mut up = voice.db(at - STEP, 1)? > a.lufs - 16.0;
    for i in 0..24 {
        let now = voice.db(at + i * STEP, 1)? > a.lufs - 16.0;
        if up && now { last = Some((i + 1) * STEP); }
        up = now;
    }
    let shift = last? + 2 * STEP;
    let release = at + shift;
    if shift > 2_600 || release > a.silence_end_ms || m.out_start_ms + m.duration_ms + shift > room.out_dur.min(a.duration_ms)
        || voice.db(release, 4)? > a.lufs - 18.0 || Levels::outro(a)?.db(release - 3 * STEP, 3)? < a.lufs - 16.0 {
        return None;
    }
    let mut next = m.clone();
    next.out_start_ms += shift;
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", letting the next voice answer the last note";
    Some(next)
}
