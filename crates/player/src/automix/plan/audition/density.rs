//! Compare a crowded beat match with a shorter phrase at the original tempos.
use super::{AutoMixSettings, Levels, Room, STEP, TrackAnalysis, TransitionKind, TransitionPlan, VOICE};
use super::super::arrange;

fn crowded(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<bool> {
    let swap = m.bass_swap?;
    let hit = swap.at_ms + swap.len_ms;
    // A long fade can already be making room. Count the time at
    // full level after the bass changes hands, excluding the fade.
    if m.kind != TransitionKind::BeatMatched || m.tempo_ratio > 0.94
        || m.in_start_ms > 4_000 || m.out_fade_start_ms - hit < 10_000
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_key.is_some()
        || b.vocal_start_ms - m.in_start_ms < 6_000 { return None; }
    if !(-60.0..0.0).contains(&a.lufs) || !(-60.0..0.0).contains(&b.lufs) { return None; }
    let old = m.out_start_ms + m.out_heard_ms(hit as f64).round() as i64;
    if a.vocal_end_ms - old < 6_000 { return None; }
    // Require singing at the handoff. A later word on its own doesn't
    // justify giving up a matching drum groove.
    let voice = Levels::ending(a, a.tail.as_ref()?.part(VOICE));
    if voice.db(old - 2_000, 20)? < a.lufs - 14.0 { return None; }

    let mid = Levels::starting(&b.head.as_ref()?.mids);
    let at = m.in_start_ms + m.in_sample_ms(hit as f64).round() as i64;
    let mut loud = 0;
    let mut change = 0.0;
    let mut previous = None::<f32>;
    let mut count = 0;
    // A pulsing bass or a sparse pickup leaves gaps for the old lead.
    // Measure both the level and the movement of the middle frequencies.
    for i in -20..20 {
        let t = (at / STEP + i) * STEP;
        if t < 0 { continue; }
        let db = (mid.db(t, 1)? - b.lufs).max(-30.0);
        if db >= -16.0 { loud += 1; }
        if let Some(last) = previous { change += (db - last).abs(); }
        previous = Some(db);
        count += 1;
    }
    Some(count >= 32 && loud * 2 > count && change <= 3.0 * (count - 1) as f32)
}

fn holds_line(m: &TransitionPlan) -> bool {
    m.kind == TransitionKind::BeatMatched && m.out_unsung_from_ms.is_none()
        && m.in_loop.is_none() && m.out_loop.is_none() && m.roll.is_none()
        && m.held_back.is_some_and(|h| h.part == crate::types::Part::Voice && h.at_ms - h.from_ms >= 2_000)
}

/// A long hold can mute the first words even if the beat match is
/// perfect. If separation isn't ready those words instead compete
/// with the old lead. Look for an entrance that works either way.
fn trades_lines(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    use super::super::{moves, sung_cut_s};
    use crate::types::MixStyle;
    // Give a band time to establish the new pulse. A short answer
    // needs a real vocal pickup close to the cue and a gradual entry.
    let overlap = next.out_fade_end_ms - next.in_delay_ms;
    let pickup = (0..=8_000).contains(&(b.vocal_start_ms - m.in_start_ms));
    let end = |p: &TransitionPlan| p.out_start_ms + p.out_held_ms().round() as i64;
    let last = a.vocals.last().map_or(a.vocal_end_ms, |line| line.end_ms);
    matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade | TransitionKind::FilterRide)
        && next.held_back.is_none() && next.out_unsung_from_ms.is_none()
        && !next.reverb.is_some_and(|r| r.fill_break)
        && next.in_fade_end_ms - next.in_delay_ms >= 500
        && (overlap >= 5_000 || (overlap >= 2_500 && pickup))
        && end(next) + STEP >= end(m).min(last)
        && next.in_start_ms <= m.in_start_ms.max(b.silence_start_ms) + STEP
        && next.in_start_ms <= b.vocal_start_ms.max(b.silence_start_ms) + STEP
        && !moves::enters_mid_line(b, next.in_start_ms as f64)
        && !b.vocals.iter().any(|v| v.start_ms < next.in_start_ms && v.end_ms > next.in_start_ms)
        && sung_cut_s(next, a, MixStyle::Dj) <= sung_cut_s(m, a, MixStyle::Dj) + STEP as f64 / 1_000.0
        && moves::lead_overlap(next, a, b) <= 0.4
}

/// Compare finished arrangements. The same alternative at the original
/// tempos can address several problems, so plan it at most once.
pub(in super::super) fn compare(
    m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, loose: bool,
    extra: Option<&crate::automix::flow::Reserve>,
) -> Option<(TransitionPlan, Option<super::Found>)> {
    let dense = crowded(m, a, b) == Some(true);
    let held = holds_line(m);
    let forced = loose && bends_both(m);
    let other = if dense || forced || held {
        if extra.is_some_and(|budget| !budget.take()) { return None; }
        let natural = AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() };
        let (next, found) = arrange(Some(a), Some(b), room.out_dur, room.in_dur, &natural);
        found.is_none().then_some(next)
    } else { None };
    if dense && other.as_ref().is_some_and(|n| preserves_phrases(m, n, a, b)) {
        let mut next = other?;
        next.reason += ", separating a dense opening from the last verse";
        return Some((next, None));
    }
    if extra.is_none() {
        if let Some(retry) = super::verse::retry(m, a, b, room, s) { return Some(retry); }
    }
    let mut next = other?;
    if forced && keeps_lines(m, &next, a, b) {
        next.reason = "trading phrases at the recorded tempos to avoid a forced beat match".into();
    } else if held && trades_lines(m, &next, a, b) && super::verse::leaves_room(&next, a, b, s.match_loudness) {
        next.reason = "trading vocal phrases at the recorded tempos".into();
    } else {
        return None;
    }
    Some((next, None))
}

fn preserves_phrases(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let overlap = |p: &TransitionPlan| p.out_fade_end_ms - p.in_delay_ms;
    let end = |p: &TransitionPlan| p.out_start_ms + p.out_held_ms().round() as i64;
    // A long, quiet tail can keep the file playing after the singer
    // has faded out. Judge the final word against the main fade.
    let release = super::super::faded_out(next).1.round() as i64;
    if !matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::FilterRide)
        || next.in_start_ms > m.in_start_ms + 4_000 || next.in_key.is_some()
        || next.in_fade_end_ms - next.in_delay_ms < 500
        || overlap(next) < 5_000 || overlap(next) > overlap(m) - 4_000
        || end(next) < end(m).min(a.silence_end_ms) || release < a.vocal_end_ms
        || next.in_start_ms + overlap(next) > b.vocal_start_ms
        || a.vocals.iter().any(|v| v.end_ms > release)
        || b.vocals.iter().any(|v| v.start_ms < next.in_start_ms + overlap(next)) { return false; }
    // A sparse opening needs the original blend to build momentum.
    // The short handoff has to establish the new part within a second.
    let Some(head) = Levels::intro(b) else { return false; };
    if !head.db(next.in_start_ms, 5).is_some_and(|db| db >= b.lufs - 10.0) { return false; }
    // A single crash after the fader is already open can dominate
    // the whole second. Require sound during the fade itself.
    let fade = next.in_fade_start_ms..next.in_fade_end_ms;
    (0..5).map(|i| i * STEP)
        .filter(|&ms| fade.contains(&(next.in_delay_ms + ms + STEP / 2)))
        .filter(|&ms| head.db(next.in_start_ms + ms, 1).is_some_and(|db| db >= b.lufs - 16.0))
        .take(2).count() == 2
}

/// When a forced match needs a large tempo change on both decks,
/// compare it with a shorter phrase at the recorded tempos. Keep the
/// match if the alternative skips music or lands on a hard cut.
fn bends_both(m: &TransitionPlan) -> bool {
    // A cut on the old mids paired with a lift on the new vocal
    // has already cleared the first verse. Preserve that answer.
    if m.out_eq.and_then(|eq| eq.mid).is_some_and(|mid| mid.db <= -6.0)
        && m.fader_ride.is_some_and(|r| !r.outgoing && r.db > 0.0) { return false; }
    m.kind == TransitionKind::BeatMatched && m.out_glide.is_some() && (m.tempo_ratio - 1.0).abs() + 1e-9 >= 0.08
        && m.out_unsung_from_ms.is_none() && m.in_loop.is_none() && m.out_loop.is_none()
        && m.out_fade_end_ms - m.in_delay_ms >= 7_500
}

fn keeps_lines(m: &TransitionPlan, next: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let overlap = |p: &TransitionPlan| p.out_fade_end_ms - p.in_delay_ms;
    let end = next.out_start_ms + next.out_fade_end_ms;
    // A room filling a break can leave the first real notes far
    // beyond the overlap. In that case keep the existing beat match.
    matches!(next.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade | TransitionKind::FilterRide)
        && !next.reverb.is_some_and(|room| room.fill_break)
        && next.in_start_ms <= m.in_start_ms + STEP
        && next.in_start_ms <= b.vocal_start_ms.max(b.silence_start_ms) + STEP
        && (2_500..=overlap(m) - 5_000).contains(&overlap(next))
        && end + STEP >= a.vocal_end_ms
        && super::verse::keeps_ending(a, m, next)
        && !a.vocals.iter().any(|v| v.end_ms > end)
        && !b.vocals.iter().any(|v| v.start_ms < next.in_start_ms && v.end_ms > next.in_start_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Edge};
    use crate::automix::plan::blank;

    #[test]
    fn trading_sung_lines_needs_time_for_the_pickup_and_both_phrases() {
        use crate::types::{HeldBack, Part};
        let a = TrackAnalysis { silence_end_ms: 60_000, vocal_end_ms: 55_000, ..Default::default() };
        let mut b = TrackAnalysis { vocal_start_ms: 6_000, ..Default::default() };
        let mut m = blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 5_000, at_ms: 12_000, db: -60.0 });
        assert!(holds_line(&m));
        m.held_back.as_mut().unwrap().from_ms = 11_000;
        assert!(!holds_line(&m));
        m.held_back.as_mut().unwrap().from_ms = 5_000;
        m.held_back.as_mut().unwrap().part = Part::Drums;
        assert!(!holds_line(&m));
        m.held_back.as_mut().unwrap().part = Part::Voice;
        let mut next = blank(TransitionKind::ReverbWash, 56_000, 0, 4_000, String::new());
        next.in_fade_end_ms = 1_000;
        assert!(trades_lines(&m, &next, &a, &b));
        next.in_fade_end_ms = 20;
        assert!(!trades_lines(&m, &next, &a, &b));
        next.in_fade_end_ms = 1_000;
        b.vocal_start_ms = 24_000;
        assert!(!trades_lines(&m, &next, &a, &b));
        let mut longer = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        assert!(trades_lines(&m, &longer, &a, &b));
        longer.in_start_ms = 2_000;
        assert!(!trades_lines(&m, &longer, &a, &b));
        longer.in_start_ms = 0;
        longer.out_start_ms -= 10_000;
        assert!(!trades_lines(&m, &longer, &a, &b));
    }

    #[test]
    fn a_sustained_opening_can_bury_a_line_even_before_the_new_singer_enters() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Default::default() };
        tail.parts[VOICE * n + 180..VOICE * n + 250].fill(32);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, vocal_end_ms: 50_000, tail: Some(tail), ..Default::default()
        };
        let mut b = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, vocal_start_ms: 25_000,
            head: Some(Edge { mids: vec![32; n], ..Default::default() }), ..Default::default()
        };
        let mut m = blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 25_000;
        m.tempo_ratio = 0.92;
        m.bass_swap = Some(BassSwap { at_ms: 9_000, len_ms: 1_000, cut_hz: 180.0 });
        assert_eq!(crowded(&m, &a, &b), Some(true));
        m.out_fade_start_ms = 16_000;
        assert_ne!(crowded(&m, &a, &b), Some(true));
        m.out_fade_start_ms = 25_000;
        for db in b.head.as_mut().unwrap().mids.iter_mut().step_by(2) { *db = 52; }
        assert_eq!(crowded(&m, &a, &b), Some(false));
        b.head.as_mut().unwrap().mids.fill(32);
        a.tail.as_mut().unwrap().parts.fill(160);
        assert_ne!(crowded(&m, &a, &b), Some(true));
        a.tail = None;
        assert_eq!(crowded(&m, &a, &b), None);
    }

    #[test]
    fn a_tempo_change_can_only_give_way_to_a_complete_phrase() {
        let a = TrackAnalysis { silence_end_ms: 60_000, vocal_end_ms: 58_000, ..Default::default() };
        let b = TrackAnalysis { vocal_start_ms: 4_000, ..Default::default() };
        let m = blank(TransitionKind::BeatMatched, 40_000, 2_000, 20_000, String::new());
        let mut next = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        assert!(keeps_lines(&m, &next, &a, &b));
        next.reverb = Some(crate::types::Reverb {
            send: crate::types::Window { start_ms: 0, end_ms: 6_000 },
            decay_s: 10.0, wet_db: -10.0, low_cut_hz: 250.0, freeze_ms: 0,
            fill_break: true, phrase_db: None, landing_db: None,
        });
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.reverb = None;
        next.in_delay_ms = 5_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.in_delay_ms = 0;
        next.in_start_ms = 3_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
        next.in_start_ms = 0;
        next.out_start_ms -= 4_000;
        assert!(!keeps_lines(&m, &next, &a, &b));
    }

    #[test]
    fn a_shorter_mix_must_leave_the_ending_and_the_first_line_intact() {
        let a = TrackAnalysis { silence_end_ms: 59_000, vocal_end_ms: 58_000, ..Default::default() };
        let mut b = TrackAnalysis {
            vocal_start_ms: 12_000, lufs: -12.0,
            head: Some(Edge { levels: vec![30; Edge::LEVELS], ..Default::default() }),
            ..Default::default()
        };
        let first = blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        let mut next = blank(TransitionKind::ReverbWash, 52_000, 1_000, 8_000, String::new());
        next.in_fade_end_ms = 3_000;
        assert!(preserves_phrases(&first, &next, &a, &b));
        // Four quiet blocks and a crash at 800 ms pass the RMS gate.
        next.in_fade_end_ms = 700;
        b.head.as_mut().unwrap().levels[5..10].copy_from_slice(&[100, 100, 90, 90, 20]);
        assert!(Levels::intro(&b).unwrap().db(1_000, 5).unwrap() >= b.lufs - 10.0);
        assert!(!preserves_phrases(&first, &next, &a, &b));
        b.head.as_mut().unwrap().levels.fill(60);
        assert!(!preserves_phrases(&first, &next, &a, &b));
        b.head.as_mut().unwrap().levels.fill(30);
        let short = blank(TransitionKind::ReverbWash, 56_000, 1_000, 4_000, String::new());
        assert!(!preserves_phrases(&first, &short, &a, &b));
        next.out_start_ms -= 2_000;
        assert!(!preserves_phrases(&first, &next, &a, &b));
        next.out_start_ms += 2_000;
        next.in_fade_end_ms = 20;
        assert!(!preserves_phrases(&first, &next, &a, &b));
        next.in_fade_end_ms = 3_000;
        next.in_start_ms = 6_000;
        assert!(!preserves_phrases(&first, &next, &a, &b));
    }
}
