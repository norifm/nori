//! Protect the recorded syllables on either side of an unaligned cut.

use super::{Levels, Records, Room, STEP, TrackAnalysis, TransitionPlan, VOICE, db, ear, step, takeover};

/// A loud prelude followed by digital silence can fool the onset
/// detector. Don't cut into it and strand the listener in the gap.
pub(super) fn restart(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    if m.in_fade_start_ms != at || m.bass_swap.is_none() || m.in_start_ms <= b.silence_start_ms
        || m.out_fade_end_ms < at + 2_000 || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some() {
        return None;
    }
    let head = b.head.as_ref()?;
    let levels = Levels::intro(b)?;
    let limit = (b.silence_start_ms + super::super::MAX_SKIP_MS).min(room.in_dur - (m.duration_ms - at));
    let first = (m.in_start_ms / STEP + 1) * STEP;
    let cue = (first..=limit).step_by(STEP as usize).find(|&t| {
        t >= m.in_start_ms + 6 * STEP && levels.db(t - 6 * STEP, 6).is_some_and(|db| db < -72.0)
            && levels.db(t, 1).is_some_and(|db| db >= b.lufs - 12.0)
    })?;
    if b.vocal_start_ms < cue + 2_000 || b.vocals.iter().any(|v| v.start_ms < cue + 2_000)
        || levels.db(cue, 8)? < b.lufs - 6.0 { return None; }
    let voice = Levels::starting(head.part(VOICE));
    for t in (0..cue).step_by(STEP as usize) {
        if voice.db(t, 1)? > b.lufs - 12.0 { return None; }
    }

    let mut next = m.clone();
    next.in_start_ms = cue;
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", starting after a silent break";
    Some(next)
}

/// The boost limit can leave a quiet song well below the ReplayGain
/// reference. Estimate the residual step before opening the new deck.
/// Keep a vocal attack intact and require backing throughout the fade.
pub(super) fn ease_capped(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let at = m.in_delay_ms;
    let floor = crate::gain::RG2_REFERENCE_LUFS - crate::gain::BOOST_MAX_DB;
    if a.lufs >= floor || b.lufs < floor || m.in_fade_start_ms != at || m.bass_swap.is_none()
        || m.out_fade_end_ms < at + 2_000 || m.highs_in.is_some() || m.noise.is_some() || m.mid_dip.is_some()
        || b.vocal_start_ms < m.in_start_ms + 2_000 || b.vocals.iter().any(|v| v.start_ms < m.in_start_ms + 2_000) {
        return None;
    }
    let tail = Levels::outro(a)?;
    let exit = m.out_start_ms + at;
    if tail.db(exit, 4)? < tail.db(exit - 4 * STEP, 4)? - 6.0 { return None; }
    // A longer fade can hide the pickup and simply move the jump
    // to the next beat. Compare every 600 ms rise through the release.
    let head = Levels::intro(b)?;
    let relative = 10f64.powf(f64::from(floor - b.lufs) / 10.0);
    let rise = |plan: &TransitionPlan| {
        let gains = super::deck_gains(plan);
        let mut power = [0.0; 22];
        for (i, sample) in power.iter_mut().enumerate() {
            let dt = (i as i64 - 6) * STEP + STEP / 2;
            let (x, y) = gains((at + dt) as f64);
            if x > 0.0 { *sample += x * x * tail.power(exit + dt)?; }
            if dt >= 0 { *sample += y * y * relative * head.power(m.in_start_ms + dt)?; }
        }
        power.windows(6).map(|w| db(&w[3..]) - db(&w[..3])).reduce(f64::max)
    };
    let before = rise(m)?;
    if before < 8.0 { return None; }
    let mut next = m.clone();
    next.in_fade_end_ms = at + 2_000;
    if rise(&next)? > before - 2.0 { return None; }
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", easing up from a quiet recording";
    Some(next)
}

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
    // A fill can cover the resolving syllable even without a second
    // singer. Only move it when the voice ends just after the hit.
    let hit = m.out_start_ms + at;
    let offset = a.vocal_end_ms - hit;
    let shifted = (a.gap_ms <= 0 && (STEP..=2_000).contains(&offset))
        .then(|| after_line(m, a, b, room, hit - lead)).flatten();
    let m = shifted.as_ref().unwrap_or(m);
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
    after_line(m, a, b, room, at)
}

fn after_line(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64) -> Option<TransitionPlan> {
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
    let end = last?;
    let hit = m.out_start_ms + m.in_delay_ms;
    let shift = if at < hit {
        // The fill must start after the line and still land on the
        // outgoing beat. Prefer a measured hit to extrapolating tempo.
        let earliest = (end + STEP).max(a.vocal_end_ms - at);
        if let Some(beat) = a.outro_beats.iter().find(|beat| beat.sure && beat.at_ms >= hit + earliest) {
            beat.at_ms - hit
        } else {
            if !(50.0..=250.0).contains(&a.outro_bpm) || a.outro_bpm_confidence < super::super::MIN_BPM_CONFIDENCE
                || a.outro_stability < super::super::MIN_STABILITY { return None; }
            let period = 60_000.0 / a.outro_bpm;
            ((earliest as f64 / period).ceil() * period).round() as i64
        }
    } else { end + 2 * STEP };
    let release = at + shift;
    if shift > 2_600 || release > a.silence_end_ms || m.out_start_ms + m.duration_ms + shift > room.out_dur.min(a.duration_ms)
        || voice.db(release, 4)? > a.lufs - 18.0 || Levels::outro(a)?.db(release - 3 * STEP, 3)? < a.lufs - 16.0 {
        return None;
    }
    let mut next = m.clone();
    next.out_start_ms += shift;
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", letting the last note finish";
    Some(next)
}
