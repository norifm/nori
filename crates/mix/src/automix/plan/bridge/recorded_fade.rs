use super::super as plan;
use super::{Levels, STEP};
use crate::automix::plan::{Room, sings_after, sings_before};
use crate::types::{FaderRide, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// How far under the song a recorded fade-out carries its words before they stop holding up the next song, dB.
pub(in super::super) const SUNK_DB: f32 = 12.0;

/// Where a faint opening has risen to within [`SUNK_DB`] of the song, ms: until there what it sings is no second voice
/// over an ending at full level. None without levels.
pub(in super::super) fn rises_at(b: &TrackAnalysis) -> Option<i64> {
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let floor = b.lufs - SUNK_DB;
    let mut from = (b.silence_start_ms.max(0)..head.data.len() as i64 * STEP).step_by(STEP as usize);
    // A second of it, not a single hit.
    let near = from.find(|&t| head.db(t, 5).is_some_and(|db| db >= floor))?;
    (near..near + 5 * STEP).step_by(STEP as usize).find(|&t| head.db(t, 1).is_some_and(|db| db >= floor))
}

/// The same for a DJ, who leaves a song as it starts to fade: what it sings from there on is its chorus again.
const DJ_SUNK_DB: f32 = 4.0;
const DYING_MS: i64 = 7_000;
const DJ_CODA_MS: i64 = 40_000;
/// How much of what is left then a DJ has to mix over.
pub(in super::super) const DJ_FADE_MS: i64 = 8_000;

/// The last moment a second of the song is within `under` dB of its loudness, ms.
pub(in super::super) fn loud_to(a: &TrackAnalysis, under: f32) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let floor = a.lufs - under;
    let mut at = a.silence_end_ms;
    while tail.db(at - STEP, 5).is_none_or(|db| db < floor) {
        at -= STEP;
        if at < tail.start {
            return None;
        }
    }
    Some(at)
}

/// The longest coda with a voice in it a DJ goes over, and how far under its song it is.
const MURMUR_MS: i64 = 20_000;
const MURMUR_DB: f32 = 7.0;

/// Known words that go on for longer than this over a quiet coda are its last line, ms, not a note held from before.
const WORDS_MS: f64 = 3_000.0;

/// Losing the drums and bass can take the song down several dB while a
/// last line is still clear. Listen beyond the decay of the last hit.
fn exposed_line(a: &TrackAnalysis, at: i64) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let data = tail.part(plan::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
    let end = a.vocal_end_ms.min(a.silence_end_ms);
    (at + 1_000..=end - 1_000).step_by(STEP as usize)
        .any(|t| voice.db(t, 1_000 / STEP).is_some_and(|db| db >= a.lufs - SUNK_DB))
}

/// A last word can come back up inside what looks like a continuous fade
/// over longer windows. Require both a timed line through it and a rise
/// sustained for three blocks. The line time alone can run into silence.
pub(in super::super) fn returning_word(a: &TrackAnalysis) -> Option<i64> {
    let end = a.vocals.last()?.end_ms;
    let from = end - WORDS_MS as i64;
    if from <= a.vocal_end_ms || end > a.duration_ms { return None; }
    let tail = Levels::outro(a)?;
    let blocks = (1..=WORDS_MS as i64 / STEP).map(|i| from + i * STEP);
    let rises = blocks.clone().skip(2).any(|t| {
        let (Some(level), Some(was)) = (tail.db(t - 3 * STEP, 3), tail.db(t - 11 * STEP, 8)) else { return false };
        level > was + 6.0 && level > a.lufs - 10.0
            && plan::moves::sings_over(a, a.tail.as_ref(), true, (t - 2 * STEP) as f64, plan::moves::LEAD_UNDER_DB) == Some(true)
    });
    if !rises { return None; }
    blocks.rev().find(|&t| tail.db(t - STEP, 1).is_some_and(|db| db >= a.lufs - SUNK_DB))
}

/// Where a recorded fade-out stops holding up the next song, ms, in `style`, and where it is [`SUNK_DB`] down.
pub(in super::super) fn fades_from(a: &TrackAnalysis, style: crate::types::MixStyle) -> Option<(i64, i64)> {
    let deep = sinks_at(a, SUNK_DB);
    let early = (style == crate::types::MixStyle::Dj).then(|| sinks_at(a, DJ_SUNK_DB).or_else(|| {
        // A last chord dying, too, and a quiet coda nobody sings in. Known words over them are heard.
        loud_to(a, DJ_SUNK_DB).map(|at| at.max(a.stop_ms)).filter(|&at| {
            let left = a.silence_end_ms - at;
            // Someone humming on over a band that has gone is heard under the next song, not waited for.
            let murmurs = || left <= MURMUR_MS && Levels::outro(a).and_then(|tail| tail.db(at, left / STEP)).is_some_and(|db| db <= a.lufs - MURMUR_DB);
            let words = a.vocals.iter().any(|v| v.start_ms >= at || (v.end_ms - at) as f64 > WORDS_MS)
                || a.vocals.is_empty() && exposed_line(a, at);
            !words && (left <= DYING_MS || left <= DJ_CODA_MS && !sings_after(a, at as f64) || murmurs())
        })
    })).flatten();
    let from = early.or(deep)?;
    Some((from, deep.unwrap_or(a.silence_end_ms).max(from)))
}

/// Where a recorded fade-out has sunk `under` dB under the song for good, ms. Every quarter of what is left is
/// quieter than the one before: a coda that drops and stays there is no fade, and its words are heard.
pub(in super::super) fn sinks_at(a: &TrackAnalysis, under: f32) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let at = loud_to(a, under)?;
    // Less than two seconds is a last chord ringing out.
    let quarter = (a.silence_end_ms - at) / 4;
    let level = |i: i64| tail.db(at + i * quarter, (quarter / STEP).max(1));
    let falls = |i: i64| Some(level(i + 1)? <= level(i)? - 2.0);
    (quarter >= 500 && (0..3).all(|i| falls(i) == Some(true))).then_some(at)
}

/// A final shout can be louder than the instrumental answering it.
/// Cross on the last line instead of dropping the voice to tail level
/// while the next song still has several quiet bars to play.
pub(in super::super) fn over_quiet_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    let swap = m.bass_swap?;
    let tail = m.out_tail?;
    if m.kind != TransitionKind::BeatMatched || m.out_unsung_from_ms.is_some() || m.held_back.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || ride.outgoing || ride.db < 2.0 || ride.approach.is_some()
        || m.in_delay_ms != 0 || m.out_glide.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || tail.db > -8.0 || tail.end_ms < m.out_fade_end_ms + 3_000 || tail.end_ms > room.max_len
        || m.in_start_ms > b.silence_start_ms + 1_500 || b.intro_bpm <= 0.0 || b.intro_beats_per_bar != 4 {
        return None;
    }
    let out = m.out_start_ms as f64 + m.out_heard_ms(m.out_fade_end_ms as f64);
    let entry = m.in_start_ms + m.in_song_ms(m.out_fade_end_ms as f64).round() as i64;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let sung = |i: &i64| plan::moves::sings_over(a, a.tail.as_ref(), true, out + (i * STEP) as f64, plan::moves::LEAD_UNDER_DB) == Some(true);
    if (a.vocal_end_ms as f64) < out + 1_500.0 || head.db(entry - 1_000, 10)? > b.lufs - 8.0
        || (0..15).filter(sung).count() < 6 || !plan::moves::no_drums(b, m.in_start_ms as f64, entry as f64) {
        return None;
    }

    // Only skip quiet instrumental bars. Keep the existing tempo curve
    // and check the new downbeat against the grid through the pickup.
    let bar = 240_000.0 / b.intro_bpm;
    let hand = swap.at_ms + swap.len_ms;
    let start = (hand - 350).max(m.out_fade_start_ms);
    if start + 1_500 > tail.end_ms { return None; }
    for bars in [4, 2] {
        let Some(grid) = b.intro_bars.get(..=bars) else { continue };
        if grid.iter().enumerate().any(|(i, x)| x.level_db > -SUNK_DB || (x.start_ms as f64 - m.in_start_ms as f64 - i as f64 * bar).abs() > 45.0) {
            continue;
        }
        let target = m.in_start_ms as f64 + bars as f64 * bar;
        let Some(hit) = b.intro_beats.iter().find(|x| x.downbeat && x.sure && (x.at_ms as f64 - target).abs() < 20.0) else { continue };
        let cue = hit.at_ms;
        let last = cue + m.in_song_ms(tail.end_ms as f64).ceil() as i64;
        if cue > b.silence_start_ms + plan::MAX_SKIP_MS || last > room.in_dur || last > head.data.len() as i64 * STEP
            || sings_before(b, last as f64) || plan::moves::first_lead(b).is_some_and(|t| t <= last) {
            continue;
        }
        let Some(level) = head.db(cue + m.in_song_ms(hand as f64).round() as i64, 8) else { continue };
        if !(b.lufs - SUNK_DB..=b.lufs - 2.0).contains(&level) { continue; }
        let mut q = m.clone();
        q.in_start_ms = cue;
        q.out_fade_start_ms = start;
        q.out_fade_end_ms = tail.end_ms;
        q.out_tail = None;
        if let Some(lp) = &mut q.low_pass {
            lp.start_ms = start;
            lp.end_ms = tail.end_ms;
        }
        let end_ms = ride.window.end_ms.min(tail.end_ms + bar.round() as i64);
        if end_ms <= ride.window.start_ms { continue; }
        q.fader_ride = Some(FaderRide { window: Window { end_ms, ..ride.window }, ..ride });
        q.reason.push_str(", last line over the rising intro");
        return Some(q);
    }
    None
}

/// Extend a fast handoff through a recorded fade only while the
/// singer is still clear and the incoming accompaniment can sit under it.
pub(in super::super) fn recorded_release(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<i64> {
    if !matches!(m.kind, TransitionKind::FilterRide | TransitionKind::ReverbWash)
        || m.out_tail.is_some() || m.opening.is_some() || m.out_loop.is_some() || m.in_loop.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.tempo_ratio != 1.0 || m.in_key.is_some() || m.fader_ride?.outgoing || m.fader_ride?.db <= 0.0
        || a.gap_ms > 0 || a.stop_ms > 0 || m.out_fade_end_ms - m.out_fade_start_ms > 2_000
        || crate::automix::end_meter(a, a.outro_beats_per_bar) != crate::automix::end_meter(b, b.intro_beats_per_bar) {
        return None;
    }
    let at = m.out_start_ms + m.out_fade_end_ms;
    if a.vocal_end_ms < at + 2_000 || a.silence_end_ms < at + 4_000 { return None; }
    let tail = Levels::outro(a)?;
    let voice = a.tail.as_ref()?.part(plan::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - voice.len() as i64 * STEP).max(0), data: voice };
    let entry = m.in_start_ms + m.out_fade_end_ms - m.in_delay_ms;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if voice.db(at - 1_000, 10)? < a.lufs - SUNK_DB || voice.db(at + 1_000, 10)? < a.lufs - 18.0
        || tail.db(at, 10)? < tail.db(at + 4_000, 10)? + 6.0 || head.db(entry, 10)? > b.lufs - 6.0 {
        return None;
    }

    // Leave the last second of decay to the fader. Never wait through
    // a quiet coda or the entrance of a second voice or drum pattern.
    let last = (sinks_at(a, 22.0)? + 1_000).min(room.out_dur) - m.out_start_ms;
    let end = last.min(room.max_len);
    let next = m.in_start_ms + end - m.in_delay_ms;
    (end >= m.out_fade_end_ms + 3_000 && next <= room.in_dur && !sings_before(b, next as f64)
        && plan::moves::no_drums(b, entry as f64, next as f64)
        && plan::moves::first_lead(b).is_none_or(|t| t >= next - STEP)).then_some(end)
}

/// When the record itself fades beneath a long vocal tail, release the
/// incoming instrumental as the voice recedes. Holding the full cut
/// through the reverb would leave a hole followed by a sudden rise.
pub(super) fn follow_recorded_fade(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels, head: &Levels) {
    let Some(duck) = &mut m.vocal_duck else { return };
    if m.kind != TransitionKind::MixRampFade || m.in_delay_ms != 0 || m.opening.is_some()
        || !plan::fading_vocal(a) || sings_before(b, (m.in_start_ms + m.duration_ms) as f64)
        || !b.vocals.is_empty() || m.in_fade_start_ms != 0 {
        return;
    }
    let end = a.mixramp_end_ms - m.out_start_ms;
    let bar = plan::bar_ms(a).round().clamp(1000.0, 3000.0) as i64;
    if end < 2 * bar || end >= m.out_fade_start_ms || end > duck.until_ms || end > m.in_fade_end_ms {
        return;
    }
    let Some(first) = tail.db(m.out_start_ms, 5) else { return };
    let Some(last) = tail.db(a.mixramp_end_ms, 5) else { return };
    let Some(riff) = head.db(m.in_start_ms + bar, 5) else { return };
    if last > first - 10.0 || riff + m.in_gain_db < first - 6.0 {
        return;
    }
    duck.until_ms = end;
    duck.release_ms = end - 3 * bar / 4;
    duck.db = duck.db.max(-12.0);
    m.in_fade_end_ms = m.in_fade_end_ms.min(end + bar / 4);
    m.out_fade_start_ms = end - bar;
    m.low_pass = Some(plan::low_pass(m.out_fade_start_ms, m.out_fade_end_ms, plan::SWEEP_TO_HZ_SOFT));
    if let Some(swap) = &mut m.bass_swap {
        swap.len_ms = (3 * bar / 2).min(plan::FADE_SWAP_MS.1);
        swap.at_ms = (end - 2 * bar).max(0).min(end - swap.len_ms);
    }
}
