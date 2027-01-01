//! Keep the accompaniment under a first word followed by a breath.

use super::{DECLICK_MS, Room, bridge, ear, low_pass};
use crate::types::{BandMove, BassSwap, DeckEq, Edge, TrackAnalysis, TransitionPlan, Window};

const STEP: i64 = Edge::LEVEL_MS;

/// Check the whole proposed overlap for another line or a continuing
/// beat. A single last stroke can ring out under the word.
fn accompaniment(a: &TrackAnalysis, at: i64, run: i64, returns: i64) -> Option<bool> {
    let tail = a.tail.as_ref()?;
    let start = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    if at < start || tail.parts.len() != 4 * tail.levels.len()
        || a.vocal_end_ms > at - 600 || a.vocals.iter().any(|v| v.end_ms > at - 600) { return None; }
    let i = ((at - start + STEP / 2) / STEP) as usize;
    let n = ((run + STEP - 1) / STEP) as usize;
    let level = tail.levels.get(i..i + n.max(10))?;
    let db = |&v: &u8| -0.5 * f32::from(v) - a.lufs;
    let mean = |s: &[u8]| s.iter().map(db).sum::<f32>() / s.len() as f32;
    let voice = tail.part(ear::VOICE).get(i..i + level.len())?;
    let drums = tail.part(ear::DRUMS).get(i + 1..)?.iter().take(n.max(11) - 1);
    let band = tail.part(ear::BAND).get(i + 1..)?;
    // A hat behind a sustained guitar is usually masked. With the
    // guitar gone, even a quiet pulse can interrupt the next line.
    let strokes = drums.zip(band).filter(|&(d, g)| db(d) > -13.0 || db(d) > -18.0 && db(d) >= db(g) - 6.0);
    // A strong last chord is little help if it dies before the answer.
    let until = ((returns + STEP - 1) / STEP) as usize;
    if voice.iter().map(db).any(|v| v >= -14.0) || strokes.count() >= 2
        || mean(&level[..5]) < -10.0 || mean(&level[6..9]) < -17.0 || mean(&level[until - 3..until]) < -17.0 {
        return None;
    }
    Some(mean(tail.part(ear::BASS).get(i..i + 5)?) > -15.0)
}

pub(super) fn over_ending(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let cue = m.in_delay_ms;
    let head = b.head.as_ref()?;
    if m.low_pass.is_none() || m.high_pass.is_none() || m.bass_swap.is_none() || m.out_eq.is_some()
        || m.tempo_ratio != 1.0 || cue < 620 || !(4..=DECLICK_MS as i64).contains(&(m.in_fade_end_ms - cue))
        || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs)
        || head.parts.len() != 4 * head.levels.len() { return None; }
    let first = usize::try_from(m.in_start_ms.div_euclid(STEP)).ok()?;
    let span = first..first + 21;
    let levels = head.levels.get(span.clone())?;
    let drums = head.part(ear::DRUMS).get(span.clone())?;
    let bass = head.part(ear::BASS).get(span)?;
    let db = |v: u8| -0.5 * f32::from(v) - b.lufs;
    let level = |i: usize| db(levels[i]);
    let kick = |i: usize| db(drums[i]);
    let time = |i: usize| i as i64 * STEP - m.in_start_ms % STEP;
    if !(3..10).any(|i| level(i).max(level(i + 1)) <= -11.0) { return None; }

    // Hand over on a repeated kick with bass. Without one, let the
    // next phrase come up before fading the chord all the way out.
    let pulse = (0..drums.len() - 2).find(|&i| kick(i) >= -12.0
        && db(bass[i]).max(db(bass[i + 1])) >= -14.0 && kick(i + 1).max(kick(i + 2)) >= -12.0).map(time);
    let (returns, run) = if let Some(t) = pulse.filter(|&t| t <= 3_200) {
        (t, t)
    } else {
        let i = (4..levels.len() - 1).find(|&i| level(i).min(level(i + 1)) >= -8.0
            && level(i - 2).max(level(i - 1)) <= -12.0)?;
        (time(i), time(i) + 1_150)
    };
    let end = cue + run;
    if !(1_250..=3_200).contains(&run) || end > room.max_len || end > (room.in_dur - m.in_start_ms) / 2
        || m.out_start_ms + end > a.silence_end_ms.min(room.out_dur) { return None; }
    let strong = accompaniment(a, m.out_start_ms + cue, run, returns)?;
    let mut next = m.clone();
    next.lengthen(end);
    bridge::lift_first_line(&mut next, b);
    next.out_fade_start_ms = cue + (run * 52 + 50) / 100;
    next.out_fade_end_ms = end;
    next.high_pass = None;
    next.low_pass = (!strong).then(|| low_pass(cue - 500, end, 3_200.0));
    if strong {
        let len_ms = ((run * 46 + 50) / 100).min(if pulse.is_some() { 700 } else { 1_200 });
        next.bass_swap = Some(BassSwap { at_ms: end - len_ms, len_ms, cut_hz: 85.0 });
    }
    let band = |before, after, db| Some(BandMove { window: Window { start_ms: cue - before, end_ms: cue + after }, db });
    next.out_eq = Some(DeckEq {
        low: None, mid: band(620, 100, if strong { -11.0 } else { -9.0 }), high: band(540, 180, -8.0),
    });
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::blank;
    use crate::types::{AutoMixSettings, Opening, TransitionKind, VocalSpan};

    const N: usize = 30;

    fn pair() -> (TransitionPlan, TrackAnalysis, TrackAnalysis, Room) {
        let edge = Edge { levels: vec![36; N], parts: vec![160; 4 * N], ..Default::default() };
        let a = TrackAnalysis { duration_ms: 60_000, silence_end_ms: 60_000, lufs: -14.0, tail: Some(edge.clone()), ..Default::default() };
        let mut head = edge;
        head.levels[3..10].fill(90);
        let b = TrackAnalysis { duration_ms: 60_000, vocal_start_ms: 70, lufs: -14.0, head: Some(head), ..Default::default() };
        let s = AutoMixSettings { max_transition_s: 6.0, ..Default::default() };
        let mut m = blank(TransitionKind::ReverbWash, 52_000, 50, 3_600, String::new());
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 2_020;
        m.out_fade_start_ms = 1_900;
        m.out_fade_end_ms = 3_200;
        m.bass_swap = Some(BassSwap { at_ms: 1_900, len_ms: 120, cut_hz: 180.0 });
        m.low_pass = Some(low_pass(1_900, 3_200, 1_000.0));
        m.high_pass = Some(crate::types::Sweep { start_ms: 1_900, end_ms: 3_200, from_hz: 20.0, to_hz: 400.0 });
        let room = Room::new(Some(&a), Some(&b), 0, 0, &s);
        (m, a, b, room)
    }

    #[test]
    fn bass_changes_hands_on_the_returning_kick_without_moving_the_word() {
        let (m, mut a, mut b, room) = pair();
        a.tail.as_mut().unwrap().parts[N..2 * N].fill(40);
        let head = b.head.as_mut().unwrap();
        head.parts[12] = 40;
        head.parts[14] = 40;
        head.parts[N + 13] = 40;
        let next = over_ending(&m, &a, &b, room).unwrap();
        assert_eq!(next.bass_swap, Some(BassSwap { at_ms: 3_650, len_ms: 700, cut_hz: 85.0 }));
        assert_eq!((next.out_fade_end_ms, next.duration_ms), (4_350, 4_350));
        assert!(next.low_pass.is_none() && next.high_pass.is_none());
        let eq = next.out_eq.unwrap();
        assert!(eq.low.is_none() && eq.mid.unwrap().db < eq.high.unwrap().db);
        assert!(eq.mid.unwrap().window.start_ms < m.in_delay_ms && eq.high.unwrap().window.start_ms < m.in_delay_ms);
        assert_eq!((next.out_start_ms, next.in_start_ms, next.in_delay_ms), (52_000, 50, 2_000));
        assert_eq!((next.in_fade_start_ms, next.in_fade_end_ms), (2_000, 2_020));
        a.tail.as_mut().unwrap().levels[9..12].fill(160);
        assert!(over_ending(&m, &a, &b, room).is_none());
    }

    #[test]
    fn chord_supports_a_quiet_line_until_the_answer_can_carry_it() {
        let (mut m, a, mut b, room) = pair();
        b.head.as_mut().unwrap().levels[..3].fill(56);
        assert!(!bridge::lift_first_line(&mut m, &b));
        let next = over_ending(&m, &a, &b, room).unwrap();
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.low_pass, Some(low_pass(1_500, 5_100, 3_200.0)));
        assert!(next.high_pass.is_none());
        assert!(matches!(next.opening, Some(Opening::Lead { window: Window { start_ms: 2_000, end_ms: 3_950 }, .. })));
        assert_eq!(next.in_fade_end_ms, m.in_fade_end_ms);
    }

    #[test]
    fn needs_a_breath_and_a_return_without_an_early_beat() {
        let (m, a, mut b, room) = pair();
        b.head.as_mut().unwrap().levels.fill(36);
        assert!(over_ending(&m, &a, &b, room).is_none());
        b.head.as_mut().unwrap().levels[3..].fill(90);
        assert!(over_ending(&m, &a, &b, room).is_none());
        let head = b.head.as_mut().unwrap();
        head.levels[10..].fill(36);
        head.parts[3..5].fill(36);
        head.parts[N + 3] = 36;
        assert!(over_ending(&m, &a, &b, room).is_none());
    }

    #[test]
    fn leaves_words_drums_and_short_or_unknown_endings_alone() {
        let (m, a, b, room) = pair();
        assert!(over_ending(&m, &a, &b, room).is_some());
        assert!(over_ending(&m, &a, &b, Room { max_len: 5_099, ..room }).is_none());
        assert!(over_ending(&m, &a, &b, Room { in_dur: 10_249, ..room }).is_none());
        let skip = |a: &TrackAnalysis| assert!(over_ending(&m, a, &b, room).is_none());
        skip(&TrackAnalysis { silence_end_ms: 57_099, ..a.clone() });
        skip(&TrackAnalysis { vocals: vec![VocalSpan { start_ms: 53_000, end_ms: 53_500 }], ..a.clone() });
        for range in [13..15, 3 * N + 14..3 * N + 15] {
            let mut old = a.clone();
            old.tail.as_mut().unwrap().parts[range].fill(36);
            skip(&old);
        }
        let mut hats = a.clone();
        hats.tail.as_mut().unwrap().parts[11..14].fill(58);
        skip(&hats);
        hats.tail.as_mut().unwrap().parts[2 * N + 11..2 * N + 14].fill(34);
        assert!(over_ending(&m, &hats, &b, room).is_some());
        let mut old = a;
        old.tail.as_mut().unwrap().parts.clear();
        skip(&old);
    }
}
