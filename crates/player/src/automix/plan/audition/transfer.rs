//! Audition the transfer of the foreground, separately from the level
//! of the mix. Two equally loud decks can still change places in 20 ms.

use super::{Levels, Records, Room, STEP, VOICE, db, ear, forecast, moves, step, takeover};
use crate::types::{BandMove, Beat, DeckEq, FadeCurve, FaderRide, Reverb, TransitionPlan, Window};

struct Seam {
    change: f64,
    jump: f64,
    top: f64,
    floor: f64,
    body: f64,
    landing: [f64; 5],
}

impl Seam {
    fn measure(r: &Records, m: &TransitionPlan, at: i64) -> Option<Self> {
        let [power, mid, high, incoming] = forecast::monitor::<30>(m, r.a, r.b, at - 15 * STEP, Some(at), r.gain)?;
        // Compare neighboring 400 ms windows. Count who owns the
        // melody, ignoring bass (which trades on the original beat).
        let mut share = [0.0; 29];
        let mut floor = f64::INFINITY;
        let mut top = f64::NEG_INFINITY;
        for (i, s) in share.iter_mut().enumerate() {
            let band = mid[i] + mid[i + 1] + 2.0 * (high[i] + high[i + 1]);
            *s = (incoming[i] + incoming[i + 1]) / band.max(1e-10);
            let level = db(&power[i..i + 2]);
            floor = floor.min(level);
            top = top.max(level);
        }
        let change = share.windows(3).map(|w| (w[2] - w[0]).abs()).fold(0.0, f64::max);
        let jump = step(&power) + 0.4 * step(&mid) + 0.2 * step(&high);
        let landing = std::array::from_fn(|i| mid[15 + i]);
        Some(Self { change, jump, top, floor, body: db(&power[15..20]), landing })
    }

    // Cymbals can stay loud as a new guitar takes over the melody.
    // Isolate its share of the midrange on the same fader clocks.
    // Check a full second so moving the cut one block later cannot win.
    fn riff_attack(&self, r: &Records, m: &TransitionPlan) -> Option<f64> {
        let mut solo = m.clone();
        solo.out_gain_db = -120.0;
        let [_, incoming, ..] = r.listen::<5>(&solo, m.in_delay_ms)?;
        let mut last = 0.0;
        let mut attack = 0.0_f64;
        for (mid, new) in self.landing.into_iter().zip(incoming) {
            let share = new / mid.max(1e-10);
            attack = attack.max(share - last);
            last = share;
        }
        Some(attack)
    }

    fn cost(&self) -> f64 {
        // A tenth of the foreground changing hands in 400 ms
        // trades against one dB of movement in the mix.
        10.0 * self.change + self.jump
    }
}

/// Five 200 ms blocks. A short syllable can have one strong peak
/// and two weaker neighbors. Combine that peak with the strongest
/// supported level (two out of three blocks, the first one voiced).
/// Logistic fit on 125 aligned tracks. At odds of 3:1, protect the
/// whole second. The levels are relative to the recording's loudness.
fn sung(block: &[u8], lufs: f32) -> bool {
    let Some(&loudest) = block.iter().min() else { return true };
    let peak = -0.5 * f32::from(loudest) - lufs;
    let Some(sustained) = block.windows(3).map(|w| w[0].max(w[1].min(w[2]))).min() else { return true };
    let support = -0.5 * f32::from(sustained) - lufs;
    5.04 + 0.183 * peak.clamp(-30.0, 20.0) + 0.154 * support >= 3_f32.ln()
}

fn clear(r: &Records, from: i64, to: i64) -> bool {
    let Some(head) = &r.b.head else { return false };
    let lead = head.part(VOICE);
    // Include a full second even for a shorter pickup. A line
    // straddling its last beat can otherwise slip through.
    let start = (from / STEP) as usize;
    let end = ((to + STEP - 1) / STEP) as usize;
    lead.get(start..end.max(start + 5)).is_some_and(|part| !part.windows(5).any(|w| sung(w, r.b.lufs)))
}

/// A late vocal cue can leave only silence under the outgoing decay,
/// then land the two voices together. Compare the original instrumental
/// opening at the same exit. Leave the final accent intact and close on the recorded rest.
fn instrumental(m: &TransitionPlan, r: &Records, room: Room, old: &Seam) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let cue = b.silence_start_ms;
    let exit = m.out_start_ms + at;
    let overlap = m.duration_ms - at + 800;
    if at < 800 || m.bass_swap.is_none() || m.in_start_ms - cue < 12_000
        || !(0..=1_200).contains(&(b.vocal_start_ms - m.in_start_ms))
        || a.vocal_end_ms > exit - 800 || m.reverb.is_some() || m.out_fade_end_ms < at + STEP
        || a.vocals.iter().any(|v| v.end_ms > exit - 800) || b.vocals.iter().any(|v| v.start_ms < cue + overlap)
        || overlap > room.max_len || cue + overlap > room.in_dur
        || overlap >= b.vocal_start_ms - cue || !clear(r, cue, cue + overlap)
        || !moves::no_drums(b, cue as f64, (cue + overlap) as f64) { return None; }
    let head = Levels::intro(b)?;
    let tail = Levels::outro(a)?;
    // The last stroke is still loud, followed by a real break.
    // Avoid shortening any ending that is still playing through it.
    if tail.db(exit - 3 * STEP, 2)? < a.lufs - 6.0 || tail.db(exit, 2)? > a.lufs - 12.0
        || tail.db(exit + STEP, 5)? > a.lufs - 12.0 { return None; }
    if head.db(m.in_start_ms - 3 * STEP, 3)? > b.lufs - 12.0
        || head.db(cue, 5)? < b.lufs - 10.0 || tail.db(exit - STEP, 4)? > a.lufs - 5.0 { return None; }
    let mut next = m.clone();
    next.in_start_ms = cue;
    next.in_delay_ms -= 800;
    next.in_fade_start_ms = next.in_delay_ms;
    next.out_fade_start_ms = at - 3 * STEP;
    next.out_fade_end_ms = at + STEP;
    for sweep in [&mut next.low_pass, &mut next.high_pass].into_iter().flatten() {
        sweep.start_ms = next.out_fade_start_ms;
        sweep.end_ms = next.out_fade_end_ms;
    }
    let test = Seam::measure(r, &next, at)?;
    // A quieter instrumental opening can have a lower floor than
    // the first sung word. Accept that only for a clear reduction
    // in the jump, without a new peak or a deep hole.
    if test.top > old.top + 1.0 || test.floor < old.floor - 3.0 || test.jump > old.jump - 4.0 { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason = "playing the instrumental opening through the last decay before the first line".into();
    Some(next)
}

// A brass section or a strummed guitar can keep a clear pulse after
// the drummer stops. Check the last two reliable hits on each clock.
// Even when the landing lines up, the preceding accents can flam.
fn last_hits(beats: &[Beat], at: i64) -> Option<(i64, i64)> {
    let mut hits = beats.iter().rev().filter(|b| b.sure && b.at_ms <= at + 150);
    let last = hits.next()?.at_ms - at;
    let previous = hits.next()?.at_ms - at;
    (last >= -150 && (250..=1_000).contains(&(last - previous))).then_some((last, previous))
}

fn competing_pulses(r: &Records, exit: i64, cue: i64) -> bool {
    let Some((a, prev_a)) = last_hits(&r.a.outro_beats, exit) else { return false };
    let Some((b, prev_b)) = last_hits(&r.b.intro_beats, cue) else { return false };
    // A double-time part can put a second hit on the slower beat.
    a.abs_diff(b) > 80 || (prev_a.abs_diff(prev_b) > 80
        && (2 * prev_a - a).abs_diff(prev_b) > 80 && (2 * prev_b - b).abs_diff(prev_a) > 80)
}

// A band can answer the last word with a chord on its own. Protect
// a strong attack in the final second that holds for at least 400 ms.
fn closing_chord(r: &Records, exit: i64) -> bool {
    let Some(tail) = &r.a.tail else { return false };
    let band = tail.part(ear::BAND);
    let start = r.a.duration_ms - band.len() as i64 * STEP;
    let at = ((exit - start) / STEP).max(0) as usize;
    let Some(end) = band.get(at.saturating_sub(6)..=at.min(band.len().saturating_sub(1))) else { return false };
    end.windows(3).any(|w| {
        let chord = w[1].max(w[2]);
        -0.5 * f32::from(chord) >= r.a.lufs - 6.0 && w[0].saturating_sub(chord) >= 16
    })
}

// A louder instrumental phrase can cover a softer line even if neither
// singer overlaps. Leave answers led by drums and level exchanges alone.
fn riff_clash(r: &Records, exit: i64, cue: i64) -> Option<bool> {
    let (a, b) = (r.a, r.b);
    let tail = a.tail.as_ref()?;
    let head = b.head.as_ref()?;
    let old = Levels::ending(a, &tail.mids).db(exit - 2 * STEP, 2)? - a.lufs;
    let new = Levels::starting(&head.mids).db(cue, 2)? - b.lufs;
    let band = Levels::starting(head.part(ear::BAND));
    let opening = band.db(cue, 2)?;
    let end = cue + 5 * STEP;
    Some(old >= -10.0 && new >= old + 3.0
        && opening >= Levels::starting(head.part(ear::DRUMS)).db(cue, 2)? + 6.0
        && opening.min(band.db(cue + 2 * STEP, 2)?) >= b.lufs - 9.0
        && clear(r, cue, end)
        && !(b.vocal_end_ms > b.vocal_start_ms && (cue..end).contains(&b.vocal_start_ms))
        && !b.vocals.iter().any(|v| v.start_ms < end && v.end_ms > cue)
        && moves::lead_from(b, cue).is_none_or(|t| t >= end))
}

// The first breath in a recorded fade, looking 600 ms ahead. An ad-lib
// fades along with its band. Compare the voice with what is left of the
// music as well as the song's usual level.
fn breath(voice: &Levels, tail: &Levels, lufs: f32, from: i64, to: i64) -> Option<i64> {
    let mut t = from;
    while t <= to {
        let sung = voice.db(t, 3)?;
        if sung <= lufs - 24.0 && sung <= tail.db(t, 3)? - 8.0 { return Some(t); }
        t += STEP;
    }
    None
}

// A quick switch can bury the rest of a sung fade or the band's
// final answer. Wait for the recorded release before trading leads.
// The last vocal timestamp can include seconds of near silence.
fn finish_phrase(m: &TransitionPlan, r: &Records, room: Room, beat: i64, old: &Seam) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let exit = m.out_start_ms + at;
    let cue = m.in_start_ms;
    let end = a.silence_end_ms.max(a.vocal_end_ms);
    if m.fade_curve != FadeCurve::SineSquared || m.out_fade_end_ms != m.duration_ms
        || a.stop_ms > 0 || a.gap_ms > 0 || !(3_000..=12_000).contains(&(end - exit))
        || end > room.out_dur.min(a.duration_ms) { return None; }

    let tail = Levels::outro(a)?;
    // A single quiet beat before a returning band isn't a release.
    let mut release = end - 2 * STEP;
    while release > exit && tail.db(release, 2)? < a.lufs - 14.0 { release -= STEP; }
    if !(1_600..=5_000).contains(&(release - exit)) || end - release < 1_600
        || tail.db(release + 5 * STEP, 3)? > a.lufs - 18.0 { return None; }
    let parts = a.tail.as_ref()?;
    let sung_fade = a.vocal_end_ms >= release
        && Levels::ending(a, parts.part(VOICE)).db(exit, 5)? >= a.lufs - 20.0;
    if sung_fade { return recede(m, r, room, beat, old, release, end); }
    let fade = {
        // A drumless opening can follow the last chord at its own
        // tempo. Preserve its first notes, even before the first beat.
        if a.vocal_end_ms > exit || cue > b.silence_start_ms + STEP
            || Levels::ending(a, parts.part(ear::BAND)).db(release - 4 * STEP, 4)? < a.lufs - 10.0
            || !moves::no_drums(b, cue as f64, (cue + 2_000) as f64) { return None; }
        (2 * beat).max(1_000)
    };

    let start = release - 3 * STEP;
    let length = end - start;
    let until = cue + length;
    if length < fade || length > room.max_len || until > room.in_dur.min(b.duration_ms)
        || b.vocal_start_ms < until || b.vocals.iter().any(|v| v.start_ms < until && v.end_ms > cue)
        || !clear(r, cue, cue + fade) || moves::lead_from(b, cue).is_some_and(|t| t < until)
        || moves::drums_on(a, start as f64, end as f64) && !moves::no_drums(b, cue as f64, (cue + fade) as f64)
        || a.vocals.iter().any(|v| v.end_ms > start) { return None; }
    let mut next = m.clone();
    next.out_start_ms = start - at;
    next.duration_ms = at + length;
    next.in_fade_end_ms = at + fade;
    next.out_fade_start_ms = at + fade / 2;
    next.out_fade_end_ms = next.duration_ms;
    let swap = next.bass_swap.as_mut()?;
    if !(1..=fade / 2).contains(&swap.len_ms) { return None; }
    swap.at_ms = next.out_fade_start_ms - swap.len_ms;
    for sweep in [&mut next.low_pass, &mut next.high_pass].into_iter().flatten() {
        sweep.start_ms = next.out_fade_start_ms;
        sweep.end_ms = next.out_fade_end_ms;
    }
    let test = Seam::measure(r, &next, next.out_fade_start_ms)?;
    if test.top > old.top + 1.0 || test.floor < f64::from(a.lufs) - 16.0
        || moves::lead_overlap(&next, a, b) > moves::lead_overlap(m, a, b) { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason = "letting the last phrase resolve into the opening riff".into();
    Some(next)
}

// Repeated shouts can run through a whole fade. Play the first two beats
// of the riff well below the last clear one, then open up in the breath
// after it. Later repeats are far under the new song by then.
fn recede(m: &TransitionPlan, r: &Records, room: Room, beat: i64, old: &Seam, release: i64, end: i64) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let cue = m.in_start_ms;
    let parts = a.tail.as_ref()?;
    let tail = Levels::outro(a)?;
    let voice = Levels::ending(a, parts.part(VOICE));
    let hand = breath(&voice, &tail, a.lufs, release - 3 * STEP, (release + 2_000).min(end - 1_600))?;
    let lead = 2 * beat;
    let open = 2 * lead;
    let start = hand - lead;
    let length = end - start;
    let until = cue + length;
    if start < m.out_start_ms + at || length < open || length > room.max_len || until > room.in_dur.min(b.duration_ms)
        || b.vocal_start_ms < until || b.vocals.iter().any(|v| v.start_ms < until && v.end_ms > cue)
        || !clear(r, cue, cue + open) || moves::lead_from(b, cue).is_some_and(|t| t < until)
        || moves::drums_on(a, start as f64, end as f64) && !moves::no_drums(b, cue as f64, (cue + open) as f64)
        || a.vocals.iter().any(|v| v.end_ms > hand) { return None; }
    // Keep the riff's midrange 6 dB under the line, but never so far
    // under the band that its first notes are lost.
    let blocks = (lead / STEP).max(1);
    let line = (voice.db(start, blocks)? - 6.0).max(tail.db(start, blocks)? - 12.0) - a.lufs;
    let riff = Levels::starting(&b.head.as_ref()?.mids).db(cue, blocks)? - b.lufs;
    let cut = (line - riff).min(-6.0);
    let ride = cut.max(-15.0);
    let window = Window { start_ms: at + lead, end_ms: at + open };
    let mut next = m.clone();
    next.out_start_ms = start - at;
    next.duration_ms = at + length;
    next.in_fade_end_ms = at + STEP;
    next.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: ride });
    // The faders stop at 16 dB. Make the rest of the room in the voice band.
    if cut < ride - 1.0 {
        next.in_eq = Some(DeckEq { mid: Some(BandMove { window, db: (cut - ride).max(-6.0) }), ..DeckEq::default() });
    }
    next.out_fade_start_ms = at + lead;
    next.out_fade_end_ms = next.duration_ms;
    let swap = next.bass_swap.as_mut()?;
    if !(1..=lead).contains(&swap.len_ms) { return None; }
    swap.at_ms = next.out_fade_start_ms - swap.len_ms;
    for sweep in [&mut next.low_pass, &mut next.high_pass].into_iter().flatten() {
        sweep.start_ms = next.out_fade_start_ms;
        sweep.end_ms = next.out_fade_end_ms;
    }
    // The singer still leads over the new bass. Time the change of song
    // by the plain fade.
    next.takeover_ms = takeover(&next, a, b);
    if let Some(fuller) = carry_low(&next, r, &voice, cut) { next = fuller; }
    let test = Seam::measure(r, &next, next.out_fade_start_ms)?;
    if test.top > old.top + 1.0 || test.floor < f64::from(a.lufs) - 16.0
        || moves::lead_overlap(&next, a, b) > moves::lead_overlap(m, a, b) { return None; }
    next.reason = "opening the riff in the breath after the last line".into();
    Some(next)
}

// How the mix holds up between the last words and the new riff.
struct Bridge {
    // Drop below the level the old band had just before the cue, dB.
    dip: f64,
    // How far the pickup rises above that level.
    push: f64,
    rise: f64,
    // Loudest the riff's middle and top get over the voice (power).
    mask: f64,
}

impl Bridge {
    fn measure(r: &Records, m: &TransitionPlan, voice: &Levels) -> Option<Self> {
        let cue = m.in_delay_ms;
        let [power, .., incoming] = r.listen::<40>(m, cue - 4 * STEP)?;
        let block = |ms: i64| ((ms + STEP - 1) / STEP + 4) as usize;
        let hand = block(m.out_fade_start_ms - cue);
        let end = block(m.fader_ride?.window.end_ms - cue) + 2;
        if end > power.len() { return None; }
        let before = db(&power[..4]);
        let level = |part: &[f64]| part.windows(2).map(db).collect::<Vec<_>>();
        let all = level(&power[2..end]);
        let floor = all.iter().copied().fold(f64::INFINITY, f64::min);
        let pickup = level(&power[4..hand]).into_iter().fold(f64::NEG_INFINITY, f64::max);
        let rise = all.windows(3).map(|w| w[2] - w[0]).fold(0.0, f64::max);
        // The old fader is still all the way up here.
        let mut mask = 0.0_f64;
        for (i, new) in incoming.iter().enumerate().take(hand).skip(4) {
            let source = m.out_start_ms + cue + (i as i64 - 4) * STEP + STEP / 2;
            mask = mask.max(new / voice.power(source)?.max(1e-10));
        }
        Some(Self { dip: (before - floor).max(0.0), push: pickup - before, rise, mask })
    }

    fn cost(&self) -> f64 {
        self.dip + self.rise
    }
}

// A recorded fade can leave a hole under its last words, then a jump as
// the riff opens. The bass can fill it without covering the voice. Trade
// it on the cue, and hold back only the middle and top until the breath.
fn carry_low(m: &TransitionPlan, r: &Records, voice: &Levels, cut: f32) -> Option<TransitionPlan> {
    let window = m.fader_ride?.window;
    let plain = Bridge::measure(r, m, voice)?;
    let mut best = plain.cost() - 2.0;
    let mut choice = None;
    for ride in [-12.0, -9.0, -6.0, -3.0_f32] {
        if cut > ride - 1.0 { continue; }
        let mut next = m.clone();
        next.fader_ride.as_mut()?.db = ride;
        // The low shelf's slope leaks into the bottom of the voice. Cut
        // 3 dB deeper to leave the line at least as clear as before.
        let held = Some(BandMove { window, db: cut - ride - 3.0 });
        next.in_eq = Some(DeckEq { low: None, mid: held, high: held });
        next.bass_swap.as_mut()?.at_ms = m.in_delay_ms;
        let Some(test) = Bridge::measure(r, &next, voice) else { continue };
        if test.cost() < best && test.mask <= plain.mask && test.push <= 2.0
            && test.dip <= plain.dip && test.rise <= plain.rise {
            best = test.cost();
            choice = Some(next);
        }
    }
    choice
}

// A louder reflection is only useful where a sustained chord disappears
// into the next drummer. Do not ring out a voice or a returning band.
fn chord_stop(r: &Records, exit: i64, cue: i64, send_start: i64) -> Option<bool> {
    let (a, b) = (r.a, r.b);
    let tail = a.tail.as_ref()?;
    let head = b.head.as_ref()?;
    let band = Levels::ending(a, tail.part(ear::BAND));
    Some(a.vocal_end_ms <= send_start && !a.vocals.iter().any(|v| v.end_ms > send_start)
        && Levels::ending(a, tail.part(VOICE)).db(send_start, (exit - send_start + STEP - 1) / STEP)? <= a.lufs - 18.0
        && band.db(exit - 4 * STEP, 2)?.min(band.db(exit - 2 * STEP, 2)?) >= a.lufs - 10.0
        && Levels::outro(a)?.db(exit + STEP, 5)? <= a.lufs - 18.0
        && Levels::starting(&head.mids).db(cue, 2)? >= b.lufs - 10.0
        && Levels::starting(head.part(ear::DRUMS)).db(cue, 2)? >= b.lufs - 6.0)
}

pub(super) fn blend(m: &TransitionPlan, r: &Records, room: Room) -> Option<TransitionPlan> {
    let (a, b) = (r.a, r.b);
    let at = m.in_delay_ms;
    let cue = m.in_start_ms;
    if at < 300 || m.in_fade_end_ms - at > 100 || m.in_fade_start_ms != at || m.noise.is_some() || m.highs_in.is_some()
        || m.mid_dip.is_some() || m.reverb.is_some_and(|s| s.fill_break || s.freeze_ms > 0) { return None; }
    let old = Seam::measure(r, m, at)?;
    if let Some(next) = instrumental(m, r, room, &old) { return Some(next); }
    if old.change < 0.45 && old.jump < 7.0 { return None; }
    let beat = (60_000.0 / b.intro_bpm).round().clamp(320.0, 750.0) as i64;
    let available = (cue - b.silence_start_ms).min(at).min(room.max_len - (m.duration_ms - at));
    let exit = m.out_start_ms + at;
    let dry = m.reverb.is_none() && m.bass_swap.is_some() && m.out_fade_end_ms >= at + 2_000;
    let attack = if dry && riff_clash(r, exit, cue) == Some(true) { old.riff_attack(r, m) } else { None };
    // A small apparent improvement can just be a different 200 ms
    // analysis block straddling a kick. Keep the original in a tie.
    let mut best = old.cost() - 1.25;
    let mut choice = None;
    let overlap = moves::lead_overlap(m, a, b);
    let mut consider = |next: TransitionPlan, label: &'static str| {
        if moves::lead_overlap(&next, a, b) > overlap { return; }
        let Some(test) = Seam::measure(r, &next, at) else { return };
        // Moving the first beat can bury a perfectly good attack.
        // Spend that freedom only to fill a distinct hole or tame a
        // sustained jump. A smoother handover alone is not enough.
        if next.in_start_ms - next.in_delay_ms != cue - at
            && test.floor < old.floor + 3.0 && !(old.jump >= 10.0 && test.jump <= old.jump - 4.0) { return; }
        let mut cost = test.cost();
        // Compare the same notes at the same time. Allow a slightly
        // bigger move in the cymbals if the riff itself comes in gently.
        let easing = next.in_fade_end_ms != m.in_fade_end_ms;
        if easing {
            let Some((before, after)) = attack.zip(test.riff_attack(r, &next)) else { return };
            if after >= before { return; }
            cost += 10.0 * (after - before);
        }
        let tolerance = if easing { 0.05 } else { 0.03 };
        if cost < best && test.change <= old.change + tolerance && test.jump <= old.jump + 0.5
            && test.floor >= old.floor - 0.75 && test.top <= old.top + 0.75 && test.body >= old.body - 1.0 {
            choice = Some((next, label));
            best = cost;
        }
    };
    // Give the new riff space before its downbeat, without changing
    // either song's position at the hit. Never add a second drummer.
    let protect_ending = competing_pulses(r, exit, cue) || closing_chord(r, exit);
    for beats in [1, 2, 4] {
        let lead = (beats * beat).min(available);
        if lead < 300 || beats > 1 && lead <= (beats - 1) * beat { continue; }
        let from = cue - lead;
        // By halfway through the pickup the new drums are already
        // audible. A word can end before the hit and still get buried.
        let over_word = a.vocal_end_ms >= exit - lead / 2;
        if !clear(r, from, cue) || moves::enters_mid_line(b, from as f64)
            || (protect_ending || over_word || moves::drums_on(a, (exit - lead) as f64, exit as f64))
                && !moves::no_drums(b, from as f64, cue as f64)
            || moves::lead_from(b, from).is_some_and(|t| t < cue)
            || b.vocals.iter().any(|v| v.start_ms < cue && v.end_ms > from) { continue; }
        // A loud preview can mask the last line even if the total
        // level is smooth. Compare both against their own recording.
        let next_beat = Levels::intro(b).and_then(|l| l.db(from, (lead / STEP).max(1)));
        let closing = Levels::outro(a).and_then(|l| l.db(m.out_start_ms + at - lead, (lead / STEP).max(1)));
        if next_beat.zip(closing).is_none_or(|(new, old)| new < b.lufs - 18.0 || new - b.lufs > old - a.lufs + 1.0) { continue; }
        let mut next = m.clone();
        next.in_start_ms -= lead;
        next.in_delay_ms -= lead;
        next.in_fade_start_ms = next.in_delay_ms;
        consider(next, "passing the foreground through the pickup");
    }
    if dry {
        if attack.is_some_and(|share| share >= 0.5) {
            if let Some(next) = finish_phrase(m, r, room, beat, &old) { return Some(next); }
            // Preserve the downbeat and the bass exchange. Only ease
            // the first notes when the old record still carries them.
            // Aim for half amplitude at the first forecast sample.
            // A squared sine reaches it halfway in, an equal-power
            // fade one third of the way in.
            let short = if m.fade_curve == FadeCurve::SineSquared { STEP } else { STEP + STEP / 2 };
            for fade in [short, beat] {
                let mut next = m.clone();
                next.in_fade_end_ms = at + fade;
                consider(next, "easing the opening riff over the previous phrase");
            }
        }
        let pulse = (60_000.0 / a.outro_bpm).round().clamp(320.0, 750.0) as i64;
        // Or keep the cue and answer one or more old beats earlier.
        // Leave the bass exchange on the original phrase boundary.
        // A foreground riff needs space for its first notes. Do not
        // move it under a band that is still at its usual strength.
        let resolving = a.vocal_end_ms <= exit && Levels::outro(a).and_then(|l| l.db(exit - 2 * STEP, 2))
            .is_some_and(|db| db <= a.lufs - 14.0);
        if resolving {
            for n in [1, 2, 4] {
                let advance = n * pulse;
                let heard = m.duration_ms - at + advance;
                if advance > at || heard > room.max_len || cue + heard > room.in_dur { continue; }
                if a.vocal_end_ms > exit - advance || !clear(r, cue, cue + advance) || b.vocal_end_ms > b.vocal_start_ms && b.vocal_start_ms < cue + advance + STEP
                    || moves::lead_from(b, cue).is_some_and(|t| t < cue + advance)
                    || moves::drums_on(a, (exit - advance) as f64, exit as f64) && !moves::no_drums(b, cue as f64, (cue + advance) as f64) { continue; }
                let mut next = m.clone();
                next.in_delay_ms -= advance;
                next.in_fade_start_ms = next.in_delay_ms;
                consider(next, "opening on the preceding pulse");
            }
        }
        // When both the sound and the old groove stop, try ringing
        // out only the upper part of the last two beats.
        if old.change >= 0.60 && old.jump > 6.0 && (0..=1_600).contains(&(a.silence_end_ms - exit))
            && a.vocal_end_ms <= exit - pulse && clear(r, cue, cue + beat) {
            let mut next = m.clone();
            let send = Window { start_ms: (at - 2 * pulse).max(0), end_ms: at };
            let reverb = Reverb { send, decay_s: (0.008 * beat as f32).clamp(3.0, 5.0), wet_db: -4.0, phrase_db: None,
                landing_db: None, freeze_ms: 0, fill_break: false, low_cut_hz: 380.0 };
            if old.change >= 0.90 && chord_stop(r, exit, cue, m.out_start_ms + send.start_ms) == Some(true) {
                let mut chord = next.clone();
                chord.reverb = Some(Reverb { wet_db: 0.0, ..reverb });
                consider(chord, "letting the last chord ring into the new drums");
            }
            next.reverb = Some(reverb);
            consider(next, "carrying the final accent over the change");
        }
    }
    let (mut next, label) = choice?;
    next.takeover_ms = takeover(&next, a, b).or(m.takeover_ms);
    next.reason += ", ";
    next.reason += label;
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Edge, TrackAnalysis, TransitionKind, VocalSpan};

    fn switch() -> (TransitionPlan, TrackAnalysis, TrackAnalysis, Room) {
        let n = Edge::LEVELS;
        let edge = Edge {
            levels: vec![28; n], bass_percent: vec![30; n], mids: vec![40; n],
            highs: vec![48; n], parts: vec![160; 4 * n], ..Default::default()
        };
        let a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 59_000, lufs: -12.0, outro_bpm: 120.0,
            tail: Some(edge.clone()), ..Default::default()
        };
        let b = TrackAnalysis { head: Some(edge), tail: None, intro_bpm: 120.0, ..a.clone() };
        let mut m = super::super::super::blank(TransitionKind::ReverbWash, 52_000, 0, 6_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 1_980;
        m.in_fade_start_ms = m.in_delay_ms;
        m.in_fade_end_ms = 2_000;
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 6_000;
        m.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 10_000, slows: None, loose: false, line: None, over: None };
        (m, a, b, room)
    }

    #[test]
    fn soften_a_louder_riff_without_moving_the_hit_or_burying_a_word() {
        let (m, a, mut b, room) = switch();
        let apply = |b: &TrackAnalysis| blend(&m, &Records::new(&a, b, false).unwrap(), room);
        let head = b.head.as_mut().unwrap();
        let band = ear::BAND * Edge::LEVELS;
        head.parts[band..band + 5].fill(32);
        head.highs.fill(72);
        assert!(apply(&b).is_none()); // The two riffs are level.
        b.head.as_mut().unwrap().mids.fill(32);
        let next = apply(&b).unwrap();
        assert_eq!((next.in_start_ms, next.in_delay_ms, next.bass_swap), (m.in_start_ms, m.in_delay_ms, m.bass_swap));
        assert!(next.in_fade_end_ms > m.in_fade_end_ms);
        let r = Records::new(&a, &b, false).unwrap();
        let attack = |p| Seam::measure(&r, p, m.in_delay_ms).unwrap().riff_attack(&r, p).unwrap();
        assert!(attack(&next) < attack(&m));
        b.vocals.push(VocalSpan { start_ms: 200, end_ms: 600 });
        assert!(apply(&b).is_none());
        b.vocals.clear();
        let drums = ear::DRUMS * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[drums..drums + 2].fill(30);
        assert!(apply(&b).is_none());
    }

    #[test]
    fn let_a_sung_fade_recede_before_the_riff_takes_over() {
        let (m, mut a, mut b, mut room) = switch();
        let band = ear::BAND * Edge::LEVELS;
        let voice = VOICE * Edge::LEVELS;
        a.silence_end_ms = 59_600;
        a.vocal_end_ms = 59_600;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[voice + 270..voice + 280].fill(48);
        tail.levels[270..280].copy_from_slice(&[34, 36, 36, 38, 40, 42, 44, 46, 48, 50]);
        tail.levels[280..285].fill(54);
        tail.levels[285..].fill(76);
        b.vocal_start_ms = 12_000;
        b.vocal_end_ms = 50_000;
        let head = b.head.as_mut().unwrap();
        head.parts[band..band + 25].fill(32);
        head.mids.fill(32);
        let apply = |a: &TrackAnalysis, b: &TrackAnalysis, room| {
            blend(&m, &Records::new(a, b, false).unwrap(), room)
                .filter(|next| next.out_start_ms > m.out_start_ms)
        };
        let next = apply(&a, &b, room).unwrap();
        assert_eq!(next.out_start_ms + next.out_fade_end_ms, a.vocal_end_ms);
        assert!(next.out_start_ms + next.in_delay_ms >= 55_000);
        // The voice stops at 56 s. The riff is there two beats before,
        // well below it, and only opens up afterwards.
        let hand = 56_000 - next.out_start_ms;
        assert_eq!((next.in_start_ms, next.in_delay_ms, next.out_fade_start_ms), (m.in_start_ms, hand - 1_000, hand));
        let ride = next.fader_ride.unwrap();
        assert!(!ride.outgoing && ride.db <= -6.0);
        assert_eq!(ride.window, Window { start_ms: hand, end_ms: hand + 1_000 });
        let records = Records::new(&a, &b, false).unwrap();
        let share = |t| {
            let [power, .., incoming] = records.listen::<2>(&next, t).unwrap();
            db(&incoming) - db(&power)
        };
        assert!((-20.0..-6.0).contains(&share(hand - 600)), "{}", share(hand - 600));
        // This band keeps playing under the fade, so compare the two moments.
        assert!(share(hand + 1_000) > -3.0 && share(hand + 1_000) > share(hand - 600) + 6.0);
        let swap = next.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, next.out_fade_start_ms);
        room.max_len = next.duration_ms - next.in_delay_ms - 1;
        assert!(apply(&a, &b, room).is_none());
        room.max_len = 10_000;
        a.vocals.push(VocalSpan { start_ms: 56_000, end_ms: 57_000 });
        assert!(apply(&a, &b, room).is_none());
        a.vocals.clear();
        // One more shout, already far below the song's usual level but
        // not below what is left of the band. Wait for the breath after it.
        let mut late = a.clone();
        late.tail.as_mut().unwrap().parts[voice + 280..voice + 283].fill(62);
        let later = apply(&late, &b, room).unwrap();
        assert!(later.out_start_ms > next.out_start_ms);
        // No breath at all. Never open up over the line.
        late.tail.as_mut().unwrap().parts[voice + 280..].fill(56);
        assert!(apply(&late, &b, room).is_none());
        b.head.as_mut().unwrap().parts[voice + 8..voice + 11].fill(32);
        assert!(apply(&a, &b, room).is_none());
        b.head.as_mut().unwrap().parts.clear();
        assert!(apply(&a, &b, room).is_none());
    }

    #[test]
    fn carry_the_new_bass_under_a_fading_line_without_covering_it() {
        let (m, mut a, mut b, room) = switch();
        let voice = VOICE * Edge::LEVELS;
        a.silence_end_ms = 59_600;
        a.vocal_end_ms = 59_600;
        let tail = a.tail.as_mut().unwrap();
        // The recording is already fading under the last line.
        tail.parts[voice + 270..voice + 280].fill(56);
        tail.levels[270..280].copy_from_slice(&[34, 36, 38, 40, 42, 44, 46, 48, 50, 52]);
        tail.mids[270..].fill(60);
        tail.highs[270..].fill(72);
        tail.levels[280..285].fill(60);
        tail.levels[285..].fill(76);
        b.vocal_start_ms = 12_000;
        b.vocal_end_ms = 50_000;
        let head = b.head.as_mut().unwrap();
        head.parts[ear::BAND * Edge::LEVELS..][..25].fill(32);
        head.mids.fill(32);
        head.bass_percent.fill(60);
        let plan = |b: &TrackAnalysis| {
            blend(&m, &Records::new(&a, b, false).unwrap(), room).filter(|next| next.fader_ride.is_some()).unwrap()
        };
        let next = plan(&b);
        let eq = next.in_eq.unwrap();
        let ride = next.fader_ride.unwrap();
        assert_eq!(next.bass_swap.unwrap().at_ms, next.in_delay_ms);
        assert!(eq.low.is_none() && eq.mid.is_some() && eq.mid == eq.high);
        assert_eq!(eq.mid.unwrap().window, ride.window);

        // Compare with one fader over the whole riff.
        let mut plain = next.clone();
        plain.fader_ride.as_mut().unwrap().db = (ride.db + eq.mid.unwrap().db + 3.0).max(-15.0);
        plain.in_eq = None;
        plain.bass_swap.as_mut().unwrap().at_ms = next.out_fade_start_ms - next.bass_swap.unwrap().len_ms;
        let r = Records::new(&a, &b, false).unwrap();
        let line = Levels::ending(&a, a.tail.as_ref().unwrap().part(VOICE));
        let measure = |p| Bridge::measure(&r, p, &line).unwrap();
        let (before, after) = (measure(&plain), measure(&next));
        assert!(after.dip < before.dip - 1.0 && after.rise <= before.rise, "{} {}", before.dip, after.dip);
        assert!(after.mask <= before.mask && after.push <= 2.0);

        // Without any bass there is nothing to fill the hole with.
        b.head.as_mut().unwrap().bass_percent.fill(0);
        let next = plan(&b);
        assert!(next.bass_swap.unwrap().at_ms > next.in_delay_ms);
    }

    #[test]
    fn keep_the_original_drumless_intro_for_the_last_chord() {
        let (m, mut a, mut b, room) = switch();
        let band = ear::BAND * Edge::LEVELS;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[band + 277..band + 284].fill(32);
        tail.levels[284..].fill(90);
        b.vocal_start_ms = 12_000;
        b.vocal_end_ms = 50_000;
        let head = b.head.as_mut().unwrap();
        head.parts[band..band + 15].fill(32);
        head.mids.fill(32);
        let apply = |b: &TrackAnalysis| blend(&m, &Records::new(&a, b, false).unwrap(), room);
        let next = apply(&b).unwrap();
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert!(next.out_start_ms > m.out_start_ms + 1_000);
        assert!(next.in_fade_end_ms - next.in_delay_ms >= 1_000);
        assert_eq!(next.out_start_ms + next.duration_ms, a.silence_end_ms);
        let drums = ear::DRUMS * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[drums + 4..drums + 10].fill(32);
        assert!(apply(&b).is_none_or(|next| next.out_start_ms == m.out_start_ms));
    }

    #[test]
    fn only_a_sustained_instrumental_stop_can_ring_into_the_new_drums() {
        let (m, mut a, mut b, _) = switch();
        let exit = m.out_start_ms + m.in_delay_ms;
        let stop = |a: &TrackAnalysis, b: &TrackAnalysis| {
            chord_stop(&Records::new(a, b, false).unwrap(), exit, 0, exit - 1_000) == Some(true)
        };
        let drums = ear::DRUMS * Edge::LEVELS;
        b.head.as_mut().unwrap().parts[drums..drums + 2].fill(30);
        let band = ear::BAND * Edge::LEVELS;
        let at = ((exit + STEP / 2) / STEP) as usize;
        let tail = a.tail.as_mut().unwrap();
        tail.parts[band + at - 5..band + at].fill(32);
        assert!(!stop(&a, &b)); // The band is still playing.
        a.tail.as_mut().unwrap().levels[at..].fill(120);
        assert!(stop(&a, &b));
        a.vocal_end_ms = exit - 700;
        assert!(!stop(&a, &b));
        a.vocal_end_ms = 0;
        a.tail.as_mut().unwrap().parts[band + at - 5..band + at - 1].fill(160);
        assert!(!stop(&a, &b));
    }

    #[test]
    fn protect_a_peak_with_a_quiet_syllable_beside_it_but_not_an_isolated_hit() {
        // At -12 LUFS the -27 dB neighbor is below the old -25 dB cutoff.
        assert!(sung(&[140, 38, 54, 140, 140], -12.0));
        assert!(!sung(&[140, 38, 140, 140, 140], -12.0));
        assert!(sung(&[160, 58, 74, 160, 160], -22.0));
    }
}
