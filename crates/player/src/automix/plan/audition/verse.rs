//! Two records can lock while the first line competes with the old
//! riff for several bars. Try a different cue before cutting more EQ.

use super::{
    AutoMixSettings, BandMove, DeckEq, Found, Levels, Records, Room, STEP, TrackAnalysis,
    TransitionKind, TransitionPlan, VOICE, Window, db, ear, moves, step, takeover,
};
use super::super::{harmony_fit, sung_cut_s, warp};

struct Line {
    busy: usize,
    buried: usize,
    jump: f64,
    level: f64,
}

fn measure(r: &Records, m: &TransitionPlan, line: i64) -> Option<Line> {
    let band = Levels::ending(r.a, r.a.tail.as_ref()?.part(ear::BAND));
    let voice = Levels::starting(r.b.head.as_ref()?.part(VOICE));
    let [power, mid, high, incoming] = r.listen::<20>(m, line)?;
    let mut result = Line { busy: 0, buried: 0, jump: step(&power), level: db(&power) };
    for i in 0..power.len() {
        let t = line + i as i64 * STEP;
        if t >= m.out_fade_end_ms { break; }
        let x = m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(t as f64).round() as i64;
        if voice.db(y, 1)? < r.b.lufs - 10.0 || band.db(x, 1)? < r.a.lufs - 7.0 { continue; }
        result.busy += 1;
        // The same 2 dB margin as the post-swap EQ check. Count the
        // competing notes separately, even if EQ softened their attack.
        if mid[i] + 2.0 * high[i] > 1.63 * incoming[i] { result.buried += 1; }
    }
    Some(result)
}

pub(super) fn keeps_ending(a: &TrackAnalysis, first: &TransitionPlan, other: &TransitionPlan) -> bool {
    let end = |m: &TransitionPlan| m.out_start_ms + m.out_held_ms().round() as i64;
    let from = end(other);
    let to = end(first).min(if a.silence_end_ms > 0 { a.silence_end_ms } else { a.duration_ms });
    if from >= to { return true; }
    if to - from > 10_000 || a.vocal_end_ms > from { return false; }
    let Some(tail) = a.tail.as_ref() else { return false };
    // A decaying chord can continue well past the last loud note.
    // Reject a new ending that would miss a returning riff or drum fill.
    [ear::BAND, ear::DRUMS].into_iter().all(|part| {
        let track = Levels::ending(a, tail.part(part));
        (from..to).step_by(STEP as usize).all(|t| track.db(t, 1).is_some_and(|db| db < a.lufs - 5.0))
    })
}

/// A sustained riff can mask a singer even with the mids turned down.
/// If the riff actually resolves a whole number of bars later, answer
/// that release instead. Keep the incoming cue and its tempo return.
pub(in super::super) fn resolve(
    m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, glide: bool,
) -> Option<TransitionPlan> {
    let bend = m.bend?;
    if m.kind != TransitionKind::BeatMatched || m.in_delay_ms != 0 || m.in_fade_end_ms < 1_000
        || m.in_key.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.out_glide.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some()
        || m.out_unsung_from_ms.is_some() || m.out_tail.is_some() || m.opening.is_some()
        || m.held_back.is_some() || m.brake.is_some() || m.vocal_duck.is_some() || m.noise.is_some()
        || m.echo.is_some() || m.reverb.is_some() || m.room_tail_ms != 0 || m.mid_dip.is_some()
        || m.highs_in.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some()
        || a.exit_ms <= m.out_start_ms || a.vocal_end_ms > m.out_start_ms
        || a.vocals.iter().any(|v| v.end_ms > m.out_start_ms) || a.outro_stability < 0.75
        || !(70.0..=185.0).contains(&a.outro_bpm) || b.vocal_start_ms < m.in_start_ms
        || b.vocal_end_ms <= b.vocal_start_ms || b.vocal_start_ms > m.in_start_ms + 1_200 { return None; }
    let period = 60_000.0 / a.outro_bpm;
    let bar = period * f64::from(crate::automix::end_meter(a, a.outro_beats_per_bar));
    let bars = ((a.exit_ms - m.out_start_ms) as f64 / bar).round();
    let start = m.out_start_ms + (bars * bar).round() as i64;
    let beat = period.round() as i64;
    let end = m.duration_ms.min(a.silence_end_ms - start)
        .min(m.wall_of_out_song((room.out_dur - start) as f64).floor() as i64);
    if bars < 2.0 || start.abs_diff(a.exit_ms) > (beat / 4) as u64
        || end < bend.end_ms.max(8 * beat) || end > room.max_len
        || m.bass_swap?.at_ms < 3 * beat || m.out_fade_start_ms < 4 * beat { return None; }

    let tail = Levels::outro(a)?;
    if tail.db(start - 1_200, 5)? < a.lufs - 4.0 || tail.db(start + STEP, 5)? > a.lufs - 9.0 { return None; }
    for part in [ear::DRUMS, VOICE] {
        let stem = Levels::ending(a, a.tail.as_ref()?.part(part));
        if (start + STEP..start + end - STEP).step_by(STEP as usize).any(|t|
            stem.db(t, 1).is_none_or(|level| level > a.lufs - 10.0)) { return None; }
    }

    let records = Records::new(a, b, glide)?;
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let before = measure(&records, m, line)?;
    if before.busy < 6 || before.buried < 4 { return None; }
    let mut next = m.clone();
    next.out_start_ms = start;
    next.duration_ms = end;
    next.out_fade_end_ms = end;
    next.out_fade_start_ms = 4 * beat;
    next.in_fade_end_ms = line.clamp(STEP, beat);
    next.low_pass = None;
    next.high_pass = None;
    next.out_eq = None;
    next.in_eq = None;
    next.fader_ride = None;
    let swap = next.bass_swap.as_mut()?;
    swap.at_ms = 2 * beat;
    swap.len_ms = 2 * beat;
    let after = measure(&records, &next, line)?;
    // Two full bands can be several dB louder than the unmasked
    // voice. Bound the new level against the song as well as the mix.
    if after.buried * 2 > before.buried || after.level < before.level.max(f64::from(a.lufs)) - 6.0
        || after.jump > before.jump.max(6.0) || !keeps_ending(a, m, &next) { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason = "beat-matched, opening line after the last riff".into();
    Some(next)
}

pub(in super::super) fn retry(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings,
    original_tempos: Option<&(TransitionPlan, Option<Found>)>,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b, room) = (alternatives.a, alternatives.b, alternatives.room);
    let simple = |p: &TransitionPlan| p.bass_swap.is_some() && p.out_unsung_from_ms.is_none()
        && p.in_key.is_none() && p.in_loop.is_none() && p.out_loop.is_none() && p.roll.is_none()
        && p.held_back.is_none() && p.brake.is_none() && p.vocal_duck.is_none();
    if first.kind != TransitionKind::BeatMatched || first.out_glide.is_none() || !simple(first)
        || first.out_fade_end_ms - first.in_delay_ms < 18_000 || room.max_len <= 16_000 { return None; }
    let lead = moves::first_lead(b)?;
    let line = |p: &TransitionPlan| p.wall_of_in_song((lead - p.in_start_ms) as f64).round() as i64;
    let at = line(first);
    if lead <= first.in_start_ms || at > first.bass_swap?.at_ms + 500 || at + 5_000 > first.out_fade_end_ms { return None; }
    let records = Records::new(a, b, s.match_loudness)?;
    let before = measure(&records, first, at)?;
    if before.busy < 13 { return None; }

    // When both decks have to move substantially and most of the
    // opening line is buried, let the old tempo resolve on its own.
    let natural = before.buried >= 13 && (first.out_glide?.to - 1.0).abs() >= 0.04;
    if natural {
        // A sustained accompaniment that fits the new melody can be
        // the point of a mashup. Keep it when the groove also lifts.
        let fits = harmony_fit(&a.tail.as_ref()?.harmony, &b.head.as_ref()?.harmony)?;
        if fits > 0.45 && super::lift(first, a, b, s.match_loudness)? > 0.0 { return None; }
    }
    // A forced bend and a buried line can both call for the same
    // recorded tempos. Recheck that plan even after spending the retry.
    let (mut other, found) = match (natural, original_tempos) {
        (true, Some((_, Some(_)))) => return None,
        (true, Some((plan, None))) => (plan.clone(), None),
        (true, None) => alternatives.try_mix(&AutoMixSettings { max_tempo_change_pct: 0.0, ..s.clone() })?,
        (false, _) => alternatives.try_mix(&AutoMixSettings { max_transition_s: 16.0, ..s.clone() })?,
    };
    if !simple(&other) || other.in_start_ms > first.in_start_ms + 4_000 || other.in_start_ms + 1_000 > lead
        || other.out_fade_end_ms - other.out_fade_start_ms < 1_500
        || other.out_fade_end_ms - other.in_delay_ms < 5_000
        || !keeps_ending(a, first, &other) || sung_cut_s(&other, a, s.style) > sung_cut_s(first, a, s.style)
        || other.out_start_ms + (other.out_heard_ms(other.out_fade_start_ms as f64) as i64) < a.vocal_end_ms { return None; }
    if natural {
        if other.kind != TransitionKind::ReverbWash || other.in_fade_end_ms > line(&other)
            || other.in_start_ms > first.in_start_ms + STEP || other.in_start_ms > b.silence_start_ms + 1_000
            || found.is_some() { return None; }
        other.reason = "keeping the original tempos through the opening riff".into();
    } else {
        if other.kind != TransitionKind::BeatMatched || found.is_none() || warp::apart_s(&other, a, b) > 0.2 { return None; }
        // Start the handoff within one beat of the line, keeping the
        // final chord under it. The original verse may still be playing
        // when this EQ move starts, in which case leave it untouched.
        let hit = other.bass_swap?.at_ms;
        let start = hit - 2_400;
        if other.out_eq.is_some() || other.in_eq.is_some() || start < other.in_delay_ms
            || other.out_start_ms + (other.out_heard_ms(start as f64) as i64) < a.vocal_end_ms
            || other.out_fade_start_ms > line(&other) + 750 || other.out_fade_start_ms < line(&other) - 2_000
            || first.out_fade_start_ms - at < 3_000 { return None; }
        let window = Window { start_ms: start, end_ms: hit + STEP };
        other.out_eq = Some(DeckEq { mid: Some(BandMove { window, db: -5.0 }), ..DeckEq::default() });
        other.takeover_ms = takeover(&other, a, b).or(other.takeover_ms);
    }
    let after = measure(&records, &other, line(&other))?;
    if (natural && 2 * after.busy > before.busy) || after.buried > before.buried || after.jump > before.jump + 1.5
        || after.level > before.level + 3.0 || after.level < (before.level - 3.0).min(f64::from(a.lufs) - 6.0) { return None; }
    other.reason += ", clearing the first line after the riff";
    Some((other, found))
}

/// A single backing under a singer can sound like a remix. When two
/// bands also play at similar levels the words can disappear between
/// them. Count both kinds of overlap after the fader rides and EQ.
fn competing_parts(m: &TransitionPlan, records: &Records) -> Option<(i64, i64)> {
    let (a, b) = (records.a, records.b);
    let old = Levels::ending(a, a.tail.as_ref()?.part(ear::BAND));
    let band = Levels::starting(b.head.as_ref()?.part(ear::BAND));
    let voice = Levels::starting(b.head.as_ref()?.part(VOICE));
    let gains = ear::faders(m, records.gain.sqrt());
    let mut singing = 0;
    let mut playing = 0;
    for t in (m.in_delay_ms..m.out_fade_end_ms).step_by(STEP as usize) {
        let t = (t + STEP / 2) as f64;
        let [left, right] = gains(t);
        if left[1] < 0.01 || right[1] < 0.01 { continue; }
        let x = m.out_start_ms + m.out_heard_ms(t).round() as i64;
        let y = m.in_start_ms + m.in_sample_ms(t).round() as i64;
        let riff = old.db(x - STEP / 2, 1)? - a.lufs + 20.0 * left[1].log10() as f32;
        if riff <= -12.0 { continue; }
        let trim = 20.0 * right[1].log10() as f32 - a.lufs;
        let competes = |db: f32| db + trim > -12.0 && (db + trim - riff).abs() < 8.0;
        if competes(voice.db(y - STEP / 2, 1)?) { singing += STEP; }
        if competes(band.db(y - STEP / 2, 1)?) { playing += STEP; }
    }
    Some((singing, playing))
}

/// A short answer is fine. A riff at the level of the singer for
/// another two seconds can hide a line even on a locked beat.
pub(in super::super) fn competition(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> f64 {
    if m.held_back.is_some() || m.out_unsung_from_ms.is_some() { return 0.0; }
    Records::new(a, b, glide).and_then(|r| competing_parts(m, &r))
        .map_or(0.0, |(voice, _)| ((voice - 3 * STEP) as f64 / 2_000.0).clamp(0.0, 1.0))
}

/// Even with the singers separated, the outgoing riff can still
/// obscure a word. At most three 200 ms blocks may compete.
pub(super) fn leaves_room(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, glide: bool) -> bool {
    let Some(records) = Records::new(a, b, glide) else { return false };
    competing_parts(m, &records).is_some_and(|(voice, _)| voice <= 3 * STEP)
}

/// If the short phrase cannot preserve both cues, keep the same beat
/// and exchange the lead instruments before the bass changes hands.
fn pass_riff(first: &TransitionPlan, records: &Records, voice: i64) -> Option<TransitionPlan> {
    let (a, b) = (records.a, records.b);
    let ride = first.fader_ride?;
    if ride.outgoing || ride.approach.is_some() || ride.db > -6.0 || first.out_eq.is_some()
        || first.in_eq.is_some() || first.mid_dip.is_some() || first.highs_in.is_some()
        || !(65.0..=185.0).contains(&a.outro_bpm) || b.vocal_start_ms <= first.in_start_ms { return None; }
    let end_ms = first.wall_of_in_song((b.vocal_start_ms - first.in_start_ms) as f64).round() as i64;
    let four_beats = (240_000.0 / a.outro_bpm / first.out_ratio_at(end_ms as f64)).round() as i64;
    let start_ms = end_ms - four_beats;
    let old = first.out_start_ms + first.out_heard_ms(start_ms as f64).round() as i64;
    if start_ms < first.in_delay_ms || end_ms > first.out_fade_start_ms || end_ms + 3_000 > first.out_fade_end_ms
        || old < a.vocal_end_ms || a.vocals.iter().any(|v| v.end_ms > old) { return None; }
    let window = Window { start_ms, end_ms };
    let mut next = first.clone();
    next.out_eq = Some(DeckEq {
        low: None, mid: Some(BandMove { window, db: -10.0 }), high: Some(BandMove { window, db: -7.0 }),
    });
    next.fader_ride = Some(crate::types::FaderRide { window, db: -5.0, ..ride });
    let (remaining, _) = competing_parts(&next, records)?;
    if remaining * 2 > voice { return None; }
    let before = measure(records, first, end_ms)?;
    let after = measure(records, &next, end_ms)?;
    if after.level < before.level - 4.0 || after.jump > before.jump + 2.0 { return None; }
    next.takeover_ms = takeover(&next, a, b);
    next.reason += ", passing the riff to the incoming singer";
    Some(next)
}

pub(in super::super) fn separate_parts(
    first: &TransitionPlan, alternatives: &mut super::super::Alternatives, s: &AutoMixSettings, matched: Found,
) -> Option<(TransitionPlan, Option<Found>)> {
    let (a, b, room) = (alternatives.a, alternatives.b, alternatives.room);
    let clear = |p: &TransitionPlan| p.in_loop.is_none() && p.out_loop.is_none() && p.roll.is_none()
        && p.held_back.is_none() && p.out_unsung_from_ms.is_none() && p.vocal_duck.is_none() && p.in_key.is_none();
    if first.kind != TransitionKind::BeatMatched || first.out_fade_end_ms - first.in_delay_ms < 24_000
        || !clear(first) || room.max_len <= 14_000 { return None; }
    let records = Records::new(a, b, s.match_loudness)?;
    let (voice, band) = competing_parts(first, &records)?;
    if voice < 3_000 || band < 1_000 { return None; }
    let mut shorter = || {
        let trial = AutoMixSettings { max_transition_s: 14.0, ..s.clone() };
        let (mut next, found) = alternatives.try_mix(&trial)?;
        if !clear(&next) || !matches!(next.kind, TransitionKind::BeatMatched | TransitionKind::ReverbWash)
            || next.in_start_ms > first.in_start_ms + STEP || next.out_fade_end_ms - next.in_delay_ms < 5_000
            || next.in_start_ms > b.vocal_start_ms || moves::enters_mid_line(b, next.in_start_ms as f64)
            || !keeps_ending(a, first, &next) || sung_cut_s(&next, a, s.style) > sung_cut_s(first, a, s.style)
            || moves::lead_overlap(&next, a, b) > 0.4 { return None; }
        // A shorter collision can still cover an entire word. Allow a
        // passing accent, provided the backing parts also stay separated.
        let (after, backing) = competing_parts(&next, &records)?;
        if after > 3 * STEP || backing > band { return None; }
        next.reason += ", clearing the backing before the first verse";
        Some((next, found))
    };
    shorter().or_else(|| pass_riff(first, &records, voice).map(|p| (p, Some(matched))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Edge;

    #[test]
    fn handing_over_the_riff_must_not_erase_the_last_line() {
        let n = Edge::LEVELS;
        let edge = |part: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            Edge { parts, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, outro_bpm: 120.0, tail: Some(edge(ear::BAND)), ..Default::default()
        };
        let mut head = edge(VOICE);
        head.parts[VOICE * n..VOICE * n + 60].fill(160);
        let b = TrackAnalysis { head: Some(head), vocal_start_ms: 12_000, lufs: -12.0, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 25_000;
        m.in_fade_end_ms = 4_000;
        m.fader_ride = Some(crate::types::FaderRide {
            db: -9.0, outgoing: false, approach: None, window: Window { start_ms: 11_000, end_ms: 14_000 },
        });
        let try_it = |a: &TrackAnalysis| {
            let records = Records::new(a, &b, false)?;
            pass_riff(&m, &records, competing_parts(&m, &records)?.0)
        };
        let next = try_it(&a).unwrap();
        assert_eq!(next.out_eq.unwrap().mid.unwrap().window.end_ms, 12_000);
        assert_eq!(next.fader_ride.unwrap().window.end_ms, 12_000);
        assert_eq!((next.in_start_ms, next.out_start_ms), (m.in_start_ms, m.out_start_ms));
        a.vocal_end_ms = 41_000;
        assert!(try_it(&a).is_none());
    }

    #[test]
    fn a_solo_over_a_riff_is_different_from_two_bands_and_a_singer() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![160; 4 * n], ..Edge::default() };
        tail.parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        let mut head = Edge { parts: vec![160; 4 * n], ..Edge::default() };
        head.parts[VOICE * n..(VOICE + 1) * n].fill(24);
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: Some(tail), ..Default::default() };
        let mut b = TrackAnalysis { head: Some(head), lufs: -12.0, ..Default::default() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 30_000, 0, 30_000, String::new());
        m.out_fade_start_ms = 26_000;
        m.in_fade_end_ms = 2_000;
        let (lead, band) = competing_parts(&m, &Records::new(&a, &b, false).unwrap()).unwrap();
        assert_eq!(competition(&m, &a, &b, false), 1.0);
        let mut instrumental = b.clone();
        let parts = &mut instrumental.head.as_mut().unwrap().parts;
        parts[VOICE * n..].fill(160);
        parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.0, "a long instrumental blend is fine");
        instrumental.head.as_mut().unwrap().parts[VOICE * n + 20..VOICE * n + 23].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.0, "a short pickup can overlap");
        instrumental.head.as_mut().unwrap().parts[VOICE * n + 20..VOICE * n + 28].fill(24);
        assert_eq!(competition(&m, &a, &instrumental, false), 0.5);
        assert!(lead > 20_000 && band == 0);
        assert!(!leaves_room(&m, &a, &b, false));
        b.head.as_mut().unwrap().parts[ear::BAND * n..(ear::BAND + 1) * n].fill(24);
        assert_eq!(competing_parts(&m, &Records::new(&a, &b, false).unwrap()), Some((lead, lead)));
        m.out_eq = Some(DeckEq {
            mid: Some(BandMove { window: Window { start_ms: 0, end_ms: 2_000 }, db: -15.0 }),
            ..Default::default()
        });
        let (lead, band) = competing_parts(&m, &Records::new(&a, &b, false).unwrap()).unwrap();
        assert!(lead <= 2_000 && band <= 2_000);
        m.out_eq.as_mut().unwrap().mid.as_mut().unwrap().window.end_ms = 200;
        assert!(leaves_room(&m, &a, &b, false));
        b.head.as_mut().unwrap().parts.clear();
        assert!(!leaves_room(&m, &a, &b, false));
        assert!(competing_parts(&m, &Records::new(&a, &b, false).unwrap()).is_none());
    }

    #[test]
    fn a_buried_line_can_use_the_tempo_trial_already_paid_for() {
        use crate::automix::plan::{Alternatives, Search, blank};
        use crate::types::{BassSwap, Glide};
        let n = Edge::LEVELS;
        let edge = |part: usize, note: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            let mut harmony = vec![0.0; 12];
            harmony[note] = 1.0;
            Edge { parts, harmony, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: Some(edge(ear::BAND, 0)), ..Default::default() };
        let mut head = edge(VOICE, 1);
        head.parts[VOICE * n..VOICE * n + 25].fill(160);
        let b = TrackAnalysis { head: Some(head), tail: None, ..a.clone() };
        let s = AutoMixSettings { max_transition_s: 20.0, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), 60_000, 60_000, &s);
        let mut trials = Alternatives { a: &a, b: &b, room, search: Search::Spent };
        let mut first = blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        first.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.94 });
        first.bass_swap = Some(BassSwap { at_ms: 6_000, len_ms: 200, cut_hz: 180.0 });
        first.out_fade_start_ms = 15_000;
        first.in_fade_end_ms = 2_000;
        let mut wash = blank(TransitionKind::ReverbWash, 55_000, 0, 5_000, String::new());
        wash.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 200, cut_hz: 180.0 });
        wash.in_fade_end_ms = 2_000;
        wash.out_fade_start_ms = 3_000;
        assert!(retry(&first, &mut trials, &s, None).is_none());
        let (plan, _) = retry(&first, &mut trials, &s, Some(&(wash, None))).unwrap();
        assert_eq!(plan.kind, TransitionKind::ReverbWash);
    }

    #[test]
    fn opening_words_can_be_buried_even_when_only_one_singer_is_present() {
        let n = Edge::LEVELS;
        let edge = |part: usize| {
            let mut parts = vec![160; 4 * n];
            parts[part * n..(part + 1) * n].fill(24);
            Edge { parts, levels: vec![24; n], bass_percent: vec![25; n], mids: vec![26; n],
                highs: vec![50; n], ..Edge::default() }
        };
        let mut a = TrackAnalysis {
            duration_ms: 60_000, lufs: -12.0, tail: Some(edge(ear::BAND)), ..Default::default()
        };
        let b = TrackAnalysis { head: Some(edge(VOICE)), tail: None, ..a.clone() };
        let mut m = crate::automix::plan::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        m.out_fade_start_ms = 15_000;
        m.in_fade_end_ms = 2_000;
        let line = |a: &TrackAnalysis, m: &TransitionPlan| measure(&Records::new(a, &b, false)?, m, 5_000);
        let full = line(&a, &m).unwrap();
        assert_eq!((full.busy, full.buried), (20, 20));
        m.out_fade_start_ms = 3_000;
        m.out_fade_end_ms = 5_000;
        assert_eq!(line(&a, &m).unwrap().busy, 0);
        m.out_fade_start_ms = 15_000;
        m.out_fade_end_ms = 20_000;
        a.tail = Some(edge(ear::DRUMS));
        assert_eq!(line(&a, &m).unwrap().busy, 0);
        a.tail.as_mut().unwrap().parts.clear();
        assert!(line(&a, &m).is_none());
    }

    #[test]
    fn closing_chord_can_decay_but_the_last_fill_and_word_must_play() {
        let n = Edge::LEVELS;
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 60_000, lufs: -12.0,
            tail: Some(Edge { parts: vec![160; 4 * n], ..Edge::default() }), ..Default::default()
        };
        let first = crate::automix::plan::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        let mut other = first.clone();
        other.out_fade_end_ms = 14_000;
        other.out_fade_start_ms = 9_000;
        assert!(keeps_ending(&a, &first, &other));
        for part in [ear::DRUMS, ear::BAND] {
            let at = (part + 1) * n - 13;
            a.tail.as_mut().unwrap().parts[at] = 26;
            assert!(!keeps_ending(&a, &first, &other));
            a.tail.as_mut().unwrap().parts[at] = 160;
        }
        a.vocal_end_ms = 55_000;
        assert!(!keeps_ending(&a, &first, &other));
        a.vocal_end_ms = 0;
        a.tail = None;
        assert!(!keeps_ending(&a, &first, &other));
    }
}
