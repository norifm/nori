use super::run_up::LANDED_MS;
use super::super as plan;
use super::takeover::{fades_away, pickup_rise, takeover};
use super::{Levels, STEP};
use crate::automix::plan::{Room, sings_before};
use crate::types::{DeckEq, Part, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// How much more bass there is on the beat a bass line comes in on than on the ones before, dB.
pub(super) const ARRIVES_DB: f32 = 10.0;

/// How well the old song leaves `m`, 0 to 1: a DJ takes a song out while it is still going, and slowly, over the next
/// one's own bass. One that runs out by itself, or is gone as soon as the bass has changed hands, only ends. None
/// without levels.
pub(in super::super) fn leaves_playing(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
    let tail = Levels::outro(a)?;
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    // One left on low is let go over bars more ([`plan::Matched::finished`]).
    let end = m.out_tail.map_or(m.out_fade_end_ms, |t| t.end_ms.min(m.out_fade_end_ms + (plan::LET_GO_BARS.0 * plan::bar_ms(a)) as i64));
    let gone = m.out_start_ms + m.out_heard_ms(end as f64) as i64;
    let before = tail.db(m.out_start_ms + m.out_heard_ms(m.in_heard_ms() as f64) as i64 - LANDED_MS, 40)?;
    let then = tail.db(gone - 5 * STEP, 15).unwrap_or(f32::NEG_INFINITY);
    let on = if then >= before - PLAYS_ON_DB.0 || answers_ending(m, a, b, &tail) {
        1.0
    } else {
        f64::from((then - before + PLAYS_ON_DB.1) / (PLAYS_ON_DB.1 - PLAYS_ON_DB.0)).clamp(0.0, 1.0)
    };
    let after = ((end - swap) as f64 / LEAVES_OVER_MS).clamp(0.0, 1.0);
    Some((0.4 + 0.6 * on) * after)
}

/// A quiet riff that blooms into a full band. Keep the whole intro
/// and check that the change in level lasts beyond the first crash.
fn band_entry(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let at = m.bass_swap.map(|x| x.at_ms + x.len_ms)?;
    let ride = m.fader_ride?;
    if a.exit_ms <= 0 || m.out_loop.is_some() || m.in_loop.is_some()
        || m.in_start_ms > b.silence_start_ms + plan::bar_ms(b) as i64
        || ride.outgoing || ride.db <= 0.0
        || sings_before(b, (b.intro_end_ms + 2_000) as f64)
    {
        return None;
    }
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if head.db(b.silence_start_ms, 5)? > b.lufs - 6.0 { return None; }
    let next = m.in_start_ms as f64 + m.in_song_ms(at as f64);
    ((next - b.intro_end_ms as f64).abs() <= 2.0 * STEP as f64
        && pickup_rise(b, m.in_start_ms, b.intro_end_ms)? >= 6.0
        && fades_away(a, a.exit_ms - 1_000, a.silence_end_ms)).then_some(at)
}

/// Prefer a measured window that still has drums to trade at the
/// entrance. Moving a finished transition would lose its beat lock.
pub(in super::super) fn late_band(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let Some(at) = band_entry(m, a, b) else { return 0.0 };
    let end = m.out_start_ms as f64 + m.out_heard_ms(at as f64);
    ((end - a.exit_ms as f64) / plan::bar_ms(a)).clamp(0.0, 1.0)
}

/// At a sudden stop the bass swap may be the very end of the fade.
/// A vocal duck there hides the start of the new line and still clips
/// the held note. Play the quiet pickup later by whole bars and let
/// just the room under the new voice carry the old note.
fn answer_shout(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    use plan::{ear, moves};
    let swap = m.bass_swap?;
    let end = swap.at_ms + swap.len_ms;
    if m.vocal_duck?.until_ms != end || m.out_fade_end_ms != end || end - m.out_fade_start_ms > 2 * STEP
        || m.kind != TransitionKind::BeatMatched || m.out_tail.is_some() || m.out_unsung_from_ms.is_some()
        || m.held_back.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.noise.is_some()
        || m.brake.is_some() || m.roll.is_some() || m.echo.is_some() || m.reverb.is_some()
        || a.gap_ms > 0 || room.slows.is_some() || a.vocal_end_ms <= m.out_start_ms
        || plan::bar_beats(b) != 4 || !(60.0..=240.0).contains(&b.intro_bpm) || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let gap = b.vocal_start_ms - m.in_start_ms;
    let first = m.wall_of_in_song(gap as f64).round() as i64;
    if gap < 2 * beat || first >= end || first < m.in_fade_start_ms && gap > 2 * bar as i64
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64
        || b.head.as_ref()?.part(ear::DRUMS).is_empty()
        || !moves::no_drums(b, m.in_start_ms as f64, (b.vocal_start_ms + beat) as f64) {
        return None;
    }
    let last = plan::held_word(a).or_else(|| {
        (a.stop_ms > 0 && a.stop_ms.abs_diff(a.vocal_end_ms) <= beat as u64).then_some(a.stop_ms)
    })?;
    let release = m.wall_of_out_heard((last - m.out_start_ms) as f64).round() as i64;
    if release < end || release > end + 3 * beat || !moves::sings_over(a, a.tail.as_ref(), true, (last - STEP) as f64, 12.0)? {
        return None;
    }
    let shift = ((m.in_song_ms(release as f64) - gap as f64 - STEP as f64 / 2.0) / bar).ceil() * bar;
    let delay = m.wall_of_in_song(shift).round() as i64;
    let fade = (m.in_fade_end_ms - m.in_fade_start_ms).min(gap - beat);
    if delay < m.in_delay_ms || delay > swap.at_ms || fade <= 0 || delay + fade > end { return None; }
    let mut q = m.clone();
    q.in_delay_ms = delay;
    q.in_fade_start_ms = delay;
    q.in_fade_end_ms = delay + fade;
    q.out_fade_start_ms = if a.stop_ms > 0 { end - beat / 2 } else { end };
    q.out_fade_end_ms = release + STEP / 2;
    q.lengthen(end + 8 * beat);
    let line = q.wall_of_in_song(gap as f64).round() as i64;
    if line < release - STEP / 2 || line > release + 3 * beat || q.duration_ms - delay > room.max_len
        || q.out_start_ms as f64 + q.out_held_ms() > room.out_dur as f64
        || q.in_start_ms as f64 + q.in_song_ms(q.duration_ms as f64) > room.in_dur as f64 {
        return None;
    }
    q.vocal_duck = None;
    q.low_pass = None;
    let send = Window { start_ms: (release - 2 * beat).max(0), end_ms: release - STEP / 2 };
    q.reverb = Some(Reverb { send, decay_s: 2.5, wet_db: -6.0, low_cut_hz: 340.0, freeze_ms: 0,
        phrase_db: None, landing_db: None, fill_break: false });
    q.takeover_ms = takeover(&q, a, b);
    q.reason = "beat-matched, the first word answers the last held note".into();
    Some(q)
}

/// Let the last note ring over a solo opening or keep a closing
/// response over the incoming band until the refrain repeats.
pub(in super::super) fn finish_response(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    use crate::types::BandMove;
    if let Some(reply) = answer_shout(m, a, b, room) {
        *m = reply;
        return;
    }
    if m.out_tail.is_none() || m.low_pass.is_none() || m.out_eq.is_none() || m.held_back.is_some()
        || m.out_unsung_from_ms.is_some() || a.vocal_end_ms < a.exit_ms || !a.vocals.is_empty()
    {
        return;
    }
    let Some(at) = band_entry(m, a, b) else { return };
    let bar = plan::bar_ms(a).round() as i64;
    let exit = m.wall_of_out_heard((a.exit_ms - m.out_start_ms) as f64) as i64;
    let end = at + 2 * bar;
    if !(bar..=2 * bar).contains(&(exit - at)) || end > m.out_fade_end_ms || at < 4 * bar {
        return;
    }
    let leave = m.out_start_ms as f64 + m.out_heard_ms(end as f64);
    if plan::Ending::of(a, room.out_dur).skipped(leave) > plan::MAX_SKIP_MS as f64 { return; }
    m.out_fade_start_ms = at + 3 * bar / 4;
    m.out_fade_end_ms = end;
    m.out_tail = None;
    m.low_pass = None;
    let window = Window { start_ms: at / 4, end_ms: at };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-1.0), high: band(-0.7) });
    m.takeover_ms = takeover(m, a, b);
    m.reason += ", last refrain over the band entrance";
}

/// When the band resolves a final instrumental phrase into the next
/// singer, its own decay does the work of the fader. Scoring that as
/// running out would bring the voice in over the last few chords.
fn answers_ending(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels) -> bool {
    let bar = plan::bar_ms(a);
    if ((a.exit_ms - a.vocal_end_ms) as f64) < 4.0 * bar || b.vocal_start_ms <= m.in_start_ms || b.vocal_end_ms <= b.vocal_start_ms {
        return false;
    }
    let release = m.wall_of_out_heard((a.exit_ms - m.out_start_ms) as f64);
    let lead = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    // Both songs must be up through the release. Allow a beat of pickup
    // or up to a phrase of the new riff before the first full voice.
    (release - 0.25 * bar..=release + 4.0 * bar).contains(&lead)
        && release >= m.in_fade_end_ms as f64 + bar && release + bar <= m.out_fade_end_ms as f64
        && release <= m.out_fade_start_ms as f64 + bar
        && !m.held_back.is_some_and(|h| h.part == Part::Voice && h.at_ms as f64 > lead)
        && tail.db(a.exit_ms - 5 * STEP, 5).is_some_and(|db| db >= a.lufs - 3.0)
        && plan::moves::sings_over(b, b.head.as_ref(), false, (b.vocal_start_ms + STEP) as f64, plan::moves::LEAD_UNDER_DB) == Some(true)
}

/// Whether the levels of an ending cover a mix that starts at `at` ms of the song, and what is weighed before it; true
/// without any.
pub(in super::super) fn measured_from(a: &TrackAnalysis, at: i64) -> bool {
    Levels::outro(a).is_none_or(|tail| at - LANDED_MS >= tail.start)
}

/// Whether the old song still plays at `end` ms into `m`, by its recording.
pub(in super::super) fn plays_on(m: &TransitionPlan, a: &TrackAnalysis, end: i64) -> bool {
    let level = |t: i64, blocks| Levels::outro(a)?.db(m.out_start_ms + m.out_heard_ms(t as f64) as i64, blocks);
    level(m.in_heard_ms() - LANDED_MS, 40).zip(level(end - 5 * STEP, 5)).is_some_and(|(before, then)| before - then < PLAYS_ON_DB.1)
}

/// From how far under its own level an ending counts as still playing, wholly and at all, dB; and how long it is heard
/// after the swap, ms.
const PLAYS_ON_DB: (f32, f32) = (5.0, 10.0);
const LEAVES_OVER_MS: f64 = 8_000.0;
