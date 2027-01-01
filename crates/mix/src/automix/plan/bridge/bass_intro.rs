use super::STEP;
use super::super as plan;
use crate::automix::plan::{Room, vocal_release};
use crate::types::{
    AutoMixSettings, BassSwap, Edge, FadeCurve, FaderRide, TrackAnalysis, TransitionKind, TransitionPlan,
    Window,
};

/// Under a long ring-out, a quiet drumless pickup can disappear
/// entirely behind the vocal cut. Cue its first measured phrase
/// if all the words still come after the fade.
pub(in super::super) fn quiet_intro(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let Some(duck) = m.vocal_duck else { return };
    let cue = b.intro_end_ms;
    let end = cue + m.duration_ms;
    let bar = plan::bar_ms(b) as i64;
    if m.in_delay_ms != 0 || m.fader_ride.is_some() || m.opening.is_some() || a.vocal_end_ms <= m.out_start_ms
        || m.out_start_ms + duck.until_ms <= a.vocal_end_ms + duck.release_ms
        || m.out_fade_start_ms <= bar || cue < m.in_start_ms + bar || cue > b.silence_start_ms + plan::MAX_SKIP_MS
        || cue.abs_diff(b.mixramp_start_ms) > STEP as u64 || end > room.in_dur
        || b.vocals.is_empty() || b.vocal_start_ms < end || !plan::moves::no_drums(b, 0.0, end as f64) {
        return;
    }
    m.in_start_ms = cue;
    m.vocal_duck = None;
    let window = Window { start_ms: m.out_fade_start_ms - bar, end_ms: m.duration_ms };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: 2.0 });
    m.reason += ", the opening phrase under the release";
}

/// A bass pulse alone can read as loud as the whole song. Cue only
/// far enough in to reach its first voice, and only through measured
/// sub-bass. An audible riff, hat or earlier vocal keeps the intro.
pub(in super::super) fn bass_cue(b: &TrackAnalysis, length: i64) -> Option<i64> {
    let first = b.vocal_start_ms;
    let cue = first - length;
    let skip = cue - b.silence_start_ms;
    if skip <= plan::MAX_SKIP_MS || skip > b.duration_ms / 4 || skip as f64 > plan::CUED_PAST_MS
        || b.silence_start_ms < 0 || b.lufs <= -60.0 || b.vocal_end_ms <= first
        || first >= b.silence_end_ms || (1..first).contains(&b.drop_ms)
        || b.vocals.iter().any(|v| v.start_ms < first) || plan::moves::first_lead(b).is_some_and(|t| t < first) {
        return None;
    }
    let h = b.head.as_ref()?;
    let n = h.levels.len();
    if n != Edge::LEVELS || cue > n as i64 * STEP || h.bass_percent.len() != n || h.highs.len() != n || h.mids.len() != n {
        return None;
    }
    let db = |v: u8| -0.5 * f32::from(v) - b.lufs;
    let mut bass_ms = 0;
    for (i, &v) in h.levels.iter().enumerate().take((first / STEP) as usize) {
        if db(h.mids[i]) > -10.0 || db(h.highs[i]) > -24.0 {
            return None;
        }
        if db(v) > -10.0 {
            if !(95..=100).contains(&h.bass_percent[i]) { return None; }
            if (b.silence_start_ms..cue).contains(&(i as i64 * STEP)) {
                bass_ms += STEP;
            }
        }
    }
    (bass_ms >= plan::MAX_SKIP_MS && 2 * bass_ms >= skip).then_some(cue)
}

/// Keep the outgoing beat at its own speed. The new lows take over
/// during the last phrase. A sung ending gets a little space, less
/// when a shout runs right up to the stop.
pub(in super::super) fn over_bass(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    use crate::types::{MixStyle, Sweep};
    if s.style != MixStyle::Dj || !s.filter_effects || !s.bass_swap || s.previous == Some(TransitionKind::FilterRide)
        || room.max_len < 12_000 || b.vocal_start_ms >= room.in_dur {
        return None;
    }
    let cue = bass_cue(b, room.max_len)?;
    let ending = plan::Ending::of(a, room.out_dur);
    let last = plan::held_word(a).unwrap_or(a.vocal_end_ms);
    let end = ending.stop.filter(|&t| ending.skipped(t) <= plan::MAX_SKIP_MS as f64 && t >= last as f64)
        .unwrap_or(ending.music_end) as i64;
    let bar = (plan::bar_ms(a) as i64).clamp(1500, 2500);
    let sung = last > end - 3 * bar;
    let space = if !sung { 0 } else if end - last < bar { bar / 2 } else { bar };
    let hand = room.max_len - space;
    let start = end - hand;
    if start < a.silence_start_ms.max(0) || end > room.out_dur || end < last || cue - b.silence_start_ms > room.in_dur / 4 {
        return None;
    }
    // A detected line can run right up to a cold stop. Keep the
    // longer fade unless the voice is still there at its release.
    let release = vocal_release(a).min(end);
    let singing = |t: i64| plan::moves::sings_over(a, a.tail.as_ref(), true, (t - STEP) as f64, plan::moves::LEAD_UNDER_DB) == Some(true);
    let fade = if sung && singing(end) {
        end - bar / 4
    } else if release > last && singing(release) {
        release - bar / 4
    } else {
        last - bar / 2
    };
    let mut p = plan::blank(TransitionKind::FilterRide, start, cue, room.max_len, "carrying the beat over a bass intro".into());
    p.in_gain_db = plan::loudness_trim(Some(a), Some(b), s);
    p.fade_curve = FadeCurve::SineSquared;
    p.in_fade_end_ms = (5 * bar).min(hand - 2 * bar);
    p.out_fade_start_ms = (fade - start).clamp(hand - 3 * bar, hand - plan::MIN_FADE_MS);
    p.out_fade_end_ms = hand;
    let at_ms = hand - bar - if sung { bar } else { plan::MIN_FADE_MS };
    p.bass_swap = Some(BassSwap { at_ms, len_ms: bar, cut_hz: plan::BASS_CUT_HZ });
    p.in_high_pass = Some(Sweep { start_ms: hand - 3 * bar, end_ms: hand, from_hz: plan::BASS_CUT_HZ, to_hz: 26.0 });
    p.high_pass = Some(Sweep { start_ms: p.out_fade_start_ms.max(hand - 2 * bar), end_ms: hand, from_hz: 24.0, to_hz: 1090.0 });
    p.takeover_ms = Some(hand);
    bass_release(&mut p, a, last, bar, ending.music_end as i64);
    if !sung {
        bass_pickup(&mut p, a, b, bar, room);
    }
    plan::soften(&mut p);
    Some(p)
}

/// If the last bar is still playing at a cold stop, a three-bar fade
/// into sub-bass alone sounds like the song ended early. Let B answer
/// just inside the last two beats. Only borrow from verified bass.
fn bass_pickup(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, bar: i64, room: Room) {
    use crate::types::{Sweep, Tail};
    use plan::ear::{BAND, BASS, DRUMS};

    let end = p.duration_ms;
    let stop = p.out_start_ms + end;
    if stop != a.stop_ms || end != p.out_fade_end_ms || p.out_fade_start_ms != end - 3 * bar
        || !plan::has_pulse(a, stop - 3 * bar, stop)
        || a.vocals.iter().any(|v| v.end_ms > stop - 3 * bar) || !(-55.0..0.0).contains(&a.lufs) {
        return;
    }
    let (Some(t), Some(swap), Some(open), Some(cut)) =
        (&a.tail, &mut p.bass_swap, &mut p.in_high_pass, &mut p.high_pass) else { return };
    let origin = (a.duration_ms - Edge::LEVELS as i64 * STEP).max(0);
    let n = (stop - origin + STEP - 1).div_euclid(STEP);
    let count = bar / STEP;
    if n < 3 * count || n > Edge::LEVELS as i64 || t.levels.len() != Edge::LEVELS || t.highs.len() != Edge::LEVELS
        || t.parts.len() != 4 * Edge::LEVELS || t.bass_percent.len() != Edge::LEVELS {
        return;
    }
    let power = |part: &[u8]| part[(n - count) as usize..n as usize].iter().map(|&v| plan::edge_power(v)).sum::<f64>();
    let total = power(&t.levels);
    if crate::automix::loudness::db(total / count as f64) < f64::from(a.lufs) - 9.0 {
        return;
    }
    let beat = bar / plan::bar_beats(a);
    let advance = (3 * beat / 2).min(bar / 2).min(Edge::LEVELS as i64 * STEP - p.in_start_ms);
    if advance < beat / 2 { return; }
    let Some(cue) = bass_cue(b, end - advance) else { return };
    if cue - b.silence_start_ms > room.in_dur / 4 {
        return;
    }
    p.in_start_ms = cue;
    p.takeover_ms = Some(end - advance);
    (open.start_ms, open.end_ms) = (end - 2 * bar, end - beat);
    // Keep an exposed pulse right through the pickup. A single
    // loud fill underneath a riff isn't a bass-led ending. Listen
    // over the original fade as well as to the last bar.
    let lows = &t.bass_percent[(n - 3 * count) as usize..n as usize];
    let bass: i64 = lows.iter().filter(|&&v| v <= 100).map(|&v| i64::from(v)).sum();
    let pulse = power(t.part(DRUMS)) + power(t.part(BASS));
    let tune = power(t.part(BAND)) + power(&t.highs);
    if bass >= 60 * lows.len() as i64 && pulse > 2.0 * tune {
        p.out_fade_start_ms = end - bar - 2 * beat;
        p.out_fade_end_ms = end - beat;
        p.out_tail = Some(Tail { db: -5.0, end_ms: end });
        (swap.at_ms, swap.len_ms) = (end - 3 * beat / 2, 3 * beat / 2);
        cut.to_hz = 135.0;
    } else {
        p.out_fade_start_ms = end - bar;
        p.low_pass = Some(Sweep { start_ms: end - 2 * bar, end_ms: end, from_hz: 18_000.0, to_hz: 1700.0 });
        (swap.at_ms, swap.len_ms) = (end - 2 * beat, beat);
        cut.to_hz = 240.0;
    }
    cut.start_ms = p.out_fade_start_ms;
    p.reason += ", answering over the last beats";
}

/// Move the whole bass intro, keeping its cue and first word fixed on B.
/// Only a sustained rest can replace time that would have played on A.
fn bass_release(p: &mut TransitionPlan, a: &TrackAnalysis, last: i64, bar: i64, music_end: i64) {
    let (Some(tail), Some(swap), Some(open), Some(cut)) =
        (&a.tail, &mut p.bass_swap, &mut p.in_high_pass, &mut p.high_pass) else { return };
    let voice = tail.part(plan::ear::VOICE);
    if tail.levels.len() != Edge::LEVELS || voice.len() != Edge::LEVELS || !(-55.0..0.0).contains(&a.lufs) {
        return;
    }
    let stop = p.out_start_ms + p.out_fade_end_ms;
    let space = p.duration_ms - p.out_fade_end_ms;
    let origin = (a.duration_ms - Edge::LEVELS as i64 * STEP).max(0);
    let n = ((stop - origin + STEP - 1) / STEP) as usize;
    let Some(levels) = tail.levels.get(..n) else { return };
    let db = |v: u8| -0.5 * f32::from(v) - a.lufs;
    let Some(i) = levels.iter().rposition(|&v| db(v) >= -10.0) else { return };
    let loud = (origin + (i + 1) as i64 * STEP).min(stop);
    let last = a.vocals.iter().fold(last, |t, v| t.max(v.end_ms));
    let gap = stop - loud;
    let beat = bar / plan::bar_beats(a);
    // Let the last note ring over the incoming lows. Answer on
    // a whole beat about two seconds later, before the pause drags.
    let ring = ((2_000 + beat / 2) / beat) * beat;
    let answer = gap >= 4_000.max(2 * bar);
    let advance = if answer {
        // A single release from near full level to a quiet floor in
        // about a second. Even one later return keeps the original fade.
        let Some(full) = levels[..=i].iter().rposition(|&v| db(v) >= -5.0) else { return };
        if loud < last || i - full > 2
            || levels[full..=i + 4].windows(2).any(|w| w[1] < w[0])
            || levels[i + 4..].iter().any(|&v| db(v) >= -20.0)
            || voice[i + 1..n].iter().any(|&v| db(v) >= -12.0) {
            return;
        }
        (gap + space - ring).min(4 * bar).min(7_500)
    } else {
        // A sung line, a full second of rest, then an instrumental
        // swell right to the stop. Borrow only from the space after it.
        if last <= 0 || stop - last < bar || space == 0 || i + 1 != n || db(levels[i]) < -5.0
            || tail.bass_percent.len() != Edge::LEVELS {
            return;
        }
        let Some(rest) = levels.iter().rposition(|&v| db(v) < -20.0) else { return };
        // The four-bar handoff starts with a bar-long bass swap.
        // A must have yielded its lows by the middle of that swap.
        let exchange = n.saturating_sub(((4 * bar - bar / 2) / STEP) as usize);
        if rest < 4 || i - rest < 6 || db(levels[i - 4]) >= -10.0 || origin + (rest - 4) as i64 * STEP < last
            || levels[rest - 4..=rest].iter().any(|&v| db(v) >= -20.0)
            || levels[rest..].windows(2).any(|w| !(-2.0..=6.0).contains(&(db(w[1]) - db(w[0]))))
            || voice[rest - 4..n].iter().any(|&v| db(v) >= -15.0)
            || tail.bass_percent[exchange..n].iter().any(|&v| v >= 15) {
            return;
        }
        (bar / 2).min(space - STEP)
    };
    // Whole 20 ms steps are exact sample counts at both 44.1 and 48 kHz.
    let shift = advance / 20 * 20;
    let start = p.out_start_ms - shift;
    let hand = (p.out_fade_end_ms + shift).min(p.duration_ms);
    let release = start + hand;
    let fade = if answer { loud } else { (release - 600).max(last).max(p.out_start_ms + p.out_fade_start_ms) };
    let len = if answer { beat } else { bar };
    let at = if answer { loud - start - len / 2 } else { hand - 4 * bar };
    if shift <= 0 || start < a.silence_start_ms.max(0) || release < music_end - plan::MAX_SKIP_MS
        || (answer && release - loud > ring + STEP) || release - fade < plan::MIN_FADE_MS
        || at - 2 * bar < p.in_fade_end_ms || at + len > hand {
        return;
    }
    p.out_start_ms = start;
    p.out_fade_start_ms = fade - start;
    p.out_fade_end_ms = hand;
    p.takeover_ms = Some(hand);
    (swap.at_ms, swap.len_ms) = (at, len);
    (open.start_ms, open.end_ms) = (at - 2 * bar, at);
    (cut.start_ms, cut.end_ms, cut.to_hz) = (fade - start, hand, 95.0);
}
