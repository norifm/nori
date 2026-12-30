use super::Levels;
use super::entry::settle;
use super::lead;
use super::super as plan;
use super::takeover::takeover;
use crate::automix::plan::{Room, sings_before};
use crate::types::{
    AutoMixSettings, BassSwap, FaderRide, Opening, TrackAnalysis, TransitionKind, TransitionPlan, Window,
};

/// When the beat ends on a sustained chord, let it resolve. Cutting
/// on the last tracked kick can lose the entire ending. Line up one
/// incoming downbeat without trying to lock two different tempos.
pub(in super::super) fn closing_chord(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    let end = a.exit_ms;
    if end <= 0 || a.gap_ms > 0 || a.stop_ms > 0 || a.silence_end_ms < end + 3500
        || a.outro_beats.iter().any(|beat| beat.sure && beat.at_ms > end + 500) {
        return None;
    }
    let tail = Levels::outro(a)?;
    let body = tail.db(end - 1000, 5)?;
    let chord = tail.db(end, 4)?;
    if body < -24.0 || chord < body - 5.0 || tail.db(end + 2500, 5)? > chord - 5.0 {
        return None;
    }
    let cue = plan::moves::music_start(Some(b), room.in_dur);
    let bar = (plan::bar_ms(a).round() as i64).clamp(1500, 3000);
    let lead = b.intro_beats.iter().filter(|beat| beat.sure && beat.downbeat)
        .map(|beat| beat.at_ms - cue).filter(|t| (1200..=3000).contains(t))
        .min_by_key(|t| t.abs_diff(bar))?;
    let start = end - lead;
    let length = lead + (2 * bar).min(a.silence_end_ms - end);
    if start < a.silence_start_ms.max(a.vocal_end_ms) || length > room.max_len || start + length > room.out_dur
        || cue + length > room.in_dur || sings_before(b, (cue + length) as f64) {
        return None;
    }
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if head.db(cue + lead, 5)? < body - 8.0 {
        return None;
    }
    let mut m = plan::blank(TransitionKind::MixRampFade, start, cue, length, "incoming downbeat under the closing chord".into());
    m.in_gain_db = plan::loudness_trim(Some(a), Some(b), s);
    m.in_fade_end_ms = lead + bar;
    m.out_fade_start_ms = (lead - bar * 2 / 3).max(0);
    m.low_pass = Some(plan::low_pass(m.out_fade_start_ms, length, plan::SWEEP_TO_HZ_SOFT));
    if s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: m.out_fade_start_ms, len_ms: bar, cut_hz: plan::BASS_CUT_HZ });
    }
    m.takeover_ms = takeover(&m, a, b);
    Some(m)
}

/// A spoken coda can sit well below the music for several seconds.
/// Let the recording get there on its own. Holding the chorus in the
/// room through the quiet part can cover the entire closing line.
pub(in super::super) fn quiet_coda(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &crate::types::AutoMixSettings) -> Option<TransitionPlan> {
    if !s.filter_effects || a.exit_ms <= 0 || a.gap_ms > 0 || a.stop_ms > 0 || !a.vocals.is_empty() || !b.vocals.is_empty()
        || a.vocal_end_ms < 8000 || a.outro_bars.is_empty() || a.silence_end_ms <= a.vocal_end_ms {
        return None;
    }
    let tail = Levels::outro(a)?;
    let quiet = tail.db(a.vocal_end_ms - 8000, 40)?;
    if !(-45.0..=(a.lufs - 14.0).min(-26.0)).contains(&quiet) {
        return None;
    }
    let end = plan::Ending::of(a, room.out_dur).leave(0.0).round() as i64;
    let end = end.max(a.vocal_end_ms + 3000).min(a.silence_end_ms);
    // Keep a short breath after the last word if the tail has room.
    let breath = (end - a.vocal_end_ms - 2600).clamp(350, 850);
    let at = (a.vocal_end_ms + breath).max(end - room.max_len.min(8500));
    let duration = end - at;
    let mut cue = plan::moves::music_start(Some(b), room.in_dur);
    if sings_before(b, cue as f64) {
        cue = b.vocal_start_ms.max(b.silence_start_ms);
    }
    if duration < 2600 || cue + duration > room.in_dur {
        return None;
    }
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if let Some(mut blend) = lead::under_speech(a, b, &head, cue, end, room) {
        blend.in_gain_db = plan::loudness_trim(Some(a), Some(b), s);
        let prior = tail.db(blend.out_start_ms - 2000, 10)?;
        settle(&mut blend, &head, &tail, prior, b, room, false);
        blend.takeover_ms = takeover(&blend, a, b);
        return Some(blend);
    }
    let prior = tail.db(at - 2000, 10)?;
    let mut m = plan::blank(TransitionKind::MixRampFade, at, cue, duration, "after the last word of a quiet coda".into());
    m.in_gain_db = plan::loudness_trim(Some(a), Some(b), s);
    let first = head.db(cue, 5)?;
    let later = head.db(cue + duration - 1000, 5)?;
    let rise = first.max(later - 6.0) + m.in_gain_db - prior;
    lead::support(&mut m, a, b, &head, &tail, room);
    if m.opening.is_some() || rise < 5.0 {
        m.in_fade_end_ms = 300;
    } else if sings_before(b, (cue + duration / 2) as f64) {
        // A long fade would hide the next singer's first syllable.
        // Get the voice in quickly at a lower level, then let it rise.
        m.in_fade_end_ms = (b.vocal_start_ms - cue + 200).clamp(300, 1500);
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, window: Window { start_ms: m.in_fade_end_ms, end_ms: duration },
            db: -(rise - 4.0).min(16.0),
        });
    } else if rise > 6.0 {
        m.opening = Some(Opening::Ramp { from_db: (-rise - 2.0).clamp(-36.0, -8.0) });
    }
    settle(&mut m, &head, &tail, prior, b, room, false);
    m.takeover_ms = takeover(&m, a, b);
    Some(m)
}
