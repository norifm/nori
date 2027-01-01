//! Two decks at the same tempo can still trip over each other. Compare
//! where the attacks fall in every pass of the loop, not the ratio of BPMs.
//! Only a clash that was measured counts. An attack the other deck leaves
//! alone is syncopation, and a missing envelope says nothing.

use super::{Entrance, Loop, TOLERANCE};
use crate::types::{Beat, Edge, TrackAnalysis};

/// Farther apart, two attacks sound like a rhythm rather than one smeared hit.
const FLAM_MS: i64 = 100;
/// Envelope steps are 2 dB. Attacks 12 dB under the loudest are ghost notes.
const GHOST: u8 = 6;
/// Lead at which the old beat still decides how the pivot is counted, 4 dB.
const OLD_BEAT_LEADS: u8 = 2;

/// The display envelope stores 2 dB per level in the upper five bits
/// and the bass fraction in the lower three.
fn level(edge: &Edge, bin: usize) -> Option<u8> { edge.waveform.get(bin).map(|v| v >> 3) }

fn bin(ms: i64) -> Option<usize> { usize::try_from(ms.div_euclid(Edge::WAVE_MS)).ok() }

/// Look for an actual rise over the preceding 80 ms, never count a
/// shared rest as an accent. The rise has to happen here: the decay of
/// a hit 50 ms early is still louder than the rest before it.
pub(super) fn accent(edge: &Edge, ms: i64) -> Option<bool> {
    let at = bin(ms)?;
    // A song can start right on its downbeat. Read what there is before
    // the next hit instead of calling it unmeasured.
    let before = edge.waveform.get(at.saturating_sub(5)..at.checked_sub(1)?)?.iter().map(|v| v >> 3).min()?;
    let near = edge.waveform.get(at.saturating_sub(3)..at + 2)?;
    Some(near.windows(3).any(|w| {
        let [earlier, prior, here] = [w[0] >> 3, w[1] >> 3, w[2] >> 3];
        here >= 10 && here >= before + 2 && here > prior && here >= earlier.min(prior) + 2
    }))
}

/// Distinct attacks in `[start, end)`, ms from `start`. Each is known to
/// one 20 ms bin. The first one can be up to a bin before `start`.
fn attacks(edge: &Edge, start: i64, end: i64) -> Vec<i64> {
    let (Some(first), Some(last)) = (bin(start.max(0)), bin(end)) else { return Vec::new() };
    let mut found: Vec<(usize, u8)> = Vec::new();
    for t in first..last.min(edge.waveform.len()) {
        let before = |n| t.checked_sub(n).and_then(|t| level(edge, t)).unwrap_or(0);
        let here = edge.waveform[t] >> 3;
        if here < 10 || here <= before(1) || here < before(1).min(before(2)) + 3 { continue; }
        match found.last_mut() {
            // One attack can take two bins to reach its peak.
            Some((at, peak)) if *at + 1 == t => *peak = here,
            _ => found.push((t, here)),
        }
    }
    let loudest = found.iter().map(|x| x.1).max().unwrap_or(0);
    found.into_iter().filter(|x| x.1 + GHOST >= loudest).map(|x| x.0 as i64 * Edge::WAVE_MS - start).collect()
}

/// Whether an opening bar that reads as pulsing keeps a beat anyone can
/// hear. Its `pulse` comes from a log spectrum, where a shimmer far under
/// a held chord counts as much as a drum. One accent is no beat. Without
/// an envelope up to `end` the reading stands.
pub(super) fn beats(song: &TrackAnalysis, start: i64, end: i64) -> bool {
    song.intro_beats.iter().any(|beat| beat.sure && (start - TOLERANCE as i64..end).contains(&beat.at_ms))
        || song.head.as_ref().filter(|edge| bin(end).is_some_and(|end| end <= edge.waveform.len()))
            .is_none_or(|edge| attacks(edge, start, end).len() > 1)
}

/// Four new pulses are only heard as such while the old beats between
/// them do not stand out, whichever drum plays them.
pub(super) fn regroups(edge: &Edge, from: i64, beats: &[Beat], pulses: i64) -> Option<bool> {
    let cue = beats.first()?.at_ms;
    let period = beats.last()?.at_ms - cue;
    let peak = |ms: i64| {
        let at = bin(ms)?;
        edge.waveform.get(at.checked_sub(1)?..at + 2)?.iter().map(|v| v >> 3).max()
    };
    let mut weakest = u8::MAX;
    for i in (0..pulses).filter(|i| i % 4 != 0) { weakest = weakest.min(peak(cue - from + i * period / pulses)?); }
    for (i, beat) in beats[..beats.len() - 1].iter().enumerate() {
        let at = beat.at_ms - from;
        if i % 3 != 0 && accent(edge, at)? && peak(at)? >= weakest.saturating_add(OLD_BEAT_LEADS) { return Some(false); }
    }
    Some(true)
}

/// Whether the old deck's loop keeps time with the opening up to the new
/// groove, on both passes. The old envelope starts at `from`.
pub(super) fn locks(slice: &Loop, beats: &[Beat], tail: &Edge, from: i64, b: &TrackAnalysis, entrance: &Entrance) -> bool {
    let Loop { cue, period, .. } = *slice;
    let (enter, hit) = (entrance.cue, entrance.hit);
    let pulses = entrance.pulses();
    // Each song may lean against its own grid by the tolerance. Leaning
    // the same way is a shared pocket, opposite ways is a double attack.
    let straight = beats.len() as i64 == pulses + 1;
    let pulse = |i: i64| if straight { beats[i as usize].at_ms - cue } else { i * period / pulses };
    let together = b.intro_beats.iter().skip_while(|x| x.at_ms < enter).take(2 * pulses as usize).zip(0..)
        .all(|(beat, i)| (i / pulses * period + pulse(i % pulses)).abs_diff(beat.at_ms - enter) <= TOLERANCE);
    if !together { return false; }

    // Sixteenths a full step apart are a rhythm at any supported tempo.
    let limit = (period / pulses / 4 - Edge::WAVE_MS).min(FLAM_MS);
    let near = |x: i64, y: i64| x.abs_diff(y) <= TOLERANCE;
    let lead_in = limit.min(cue - from);
    let mut old: Vec<i64> = attacks(tail, cue - from - lead_in, cue - from + period).into_iter().map(|t| t - lead_in).collect();
    let split = old.partition_point(|&t| t <= -Edge::WAVE_MS);
    let looped = old.split_off(split);
    // Coming round, the end of the slice can add a second hit just before
    // its own downbeat. A grace note was already there the first time.
    for &end in looped.iter().filter(|&&t| t > period - limit) {
        let doubled = looped.iter().take_while(|&&t| t < limit).any(|t| !near(t + period, end) && t + period - end < limit);
        if doubled && !old.iter().any(|t| near(t + period, end)) { return false; }
    }

    let Some(head) = b.head.as_ref().filter(|edge| !edge.waveform.is_empty()) else { return true };
    // The old deck leaves over the last beat, so a pickup fill is free there.
    let until = hit - enter - (hit - enter) / (2 * pulses);
    let new = attacks(head, enter, enter + until);
    let old: Vec<i64> = (0..2).flat_map(|pass| looped.iter().map(move |t| pass * period + t)).filter(|&t| t < until).collect();
    // Two attacks clash if they nearly meet and neither has a partner.
    // Once is an ornament. A groove that disagrees does it again.
    let alone = |t: i64, others: &[i64]| !others.iter().any(|&o| near(t, o));
    old.iter().filter(|&&x| alone(x, &new)
        && new.iter().any(|&y| (x.abs_diff(y) as i64) < limit && alone(y, &old))).count() < 2
}

#[cfg(test)]
mod tests {
    use super::super::tests::{DURATION, PERIOD, options, pair};
    use super::*;
    use crate::types::AutoMixSettings;

    const CUE: i64 = 60_000 - PERIOD;
    const PULSE: i64 = PERIOD / 4;
    const REST: u8 = 15 << 3;

    fn hit(edge: &mut Edge, ms: i64, level: u8) { edge.waveform[(ms / Edge::WAVE_MS) as usize] = level << 3; }

    fn heard(a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings) -> bool { !options(a, b, s).is_empty() }

    /// The same bar in four beats, so no regrouping is involved. Both
    /// envelopes are known and hit every beat.
    fn straight() -> (TrackAnalysis, TrackAnalysis, AutoMixSettings) {
        let (mut a, mut b, s) = pair();
        a.outro_beats = (0..=4).map(|i| Beat { at_ms: DURATION - PERIOD + i * PERIOD / 4, sure: true, downbeat: i % 4 == 0 }).collect();
        let head = b.head.as_mut().unwrap();
        head.waveform = vec![REST; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        for i in 0..=8 { hit(head, i * PERIOD / 4, 23); }
        (a, b, s)
    }

    /// Adds a hit `ms` after every beat, in both bars of the opening.
    fn offbeats(b: &mut TrackAnalysis, ms: i64) {
        for i in 0..8 { hit(b.head.as_mut().unwrap(), i * PERIOD / 4 + ms, 22); }
    }

    #[test]
    fn swung_and_straight_offbeats_do_not_share_a_loop() {
        let (mut a, b, s) = straight();
        assert!(heard(&a, &b, &s));
        for i in 0..4 { hit(a.tail.as_mut().unwrap(), CUE + i * PULSE + 2 * PULSE / 3, 22); }
        // Nothing answers the shuffle, so it is syncopation.
        assert!(heard(&a, &b, &s));
        let with = |ms| { let mut b = b.clone(); offbeats(&mut b, ms); b };
        assert!(!heard(&a, &with(PULSE / 2), &s));
        assert!(heard(&a, &with(2 * PULSE / 3), &s));
        // A sixteenth away is an answer, not a flam.
        assert!(heard(&a, &with(PULSE / 4), &s));
        // One ornament doesn't make a groove, nor do ghost notes.
        let mut once = b.clone();
        hit(once.head.as_mut().unwrap(), PULSE + PULSE / 2, 22);
        assert!(heard(&a, &once, &s));
        let mut ghosts = b.clone();
        for i in 0..8 { hit(ghosts.head.as_mut().unwrap(), i * PERIOD / 4 + PULSE / 2, 16); }
        ghosts.head.as_mut().unwrap().waveform.iter_mut().filter(|v| **v == REST).for_each(|v| *v = 11 << 3);
        assert!(heard(&a, &ghosts, &s));
        let mut unknown = with(PULSE / 2);
        unknown.head.as_mut().unwrap().waveform.clear();
        assert!(heard(&a, &unknown, &s));
    }

    #[test]
    fn both_drummers_may_lean_only_the_same_way() {
        let (a, b, s) = straight();
        let lean = |old: i64, new: i64| {
            let (mut a, mut b) = (a.clone(), b.clone());
            a.outro_beats[2].at_ms += old;
            b.intro_beats[6].at_ms += new;
            heard(&a, &b, &s)
        };
        assert!(lean(30, 30));
        assert!(lean(0, 30));
        assert!(!lean(-30, 30));
    }

    #[test]
    fn a_short_loop_must_still_meet_the_second_bar() {
        let (mut a, b, s) = pair();
        let late = |i: usize| { let mut b = b.clone(); b.intro_beats[i].at_ms += 15; b };
        assert!(heard(&a, &late(7), &s));
        for (i, beat) in a.outro_beats.iter_mut().enumerate() { beat.at_ms = DURATION - PERIOD + i as i64 * (PERIOD - 16) / 3; }
        assert!(heard(&a, &b, &s));
        assert!(heard(&a, &late(1), &s));
        assert!(!heard(&a, &late(7), &s));
    }

    #[test]
    fn the_decay_of_an_early_hit_does_not_answer_a_triplet() {
        let (mut a, mut b, s) = pair();
        let at = 6;
        a.tail.as_mut().unwrap().waveform[(CUE / Edge::WAVE_MS) as usize + at] = 23 << 3;
        // The same ringing hit on the triplet, then 60 ms before it.
        for (early, fits) in [(0, true), (3, false)] {
            let head = b.head.as_mut().unwrap();
            head.waveform = vec![REST; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
            for pass in [0, (PERIOD / Edge::WAVE_MS) as usize] {
                for (i, level) in [23, 22, 21, 20].into_iter().enumerate() { head.waveform[pass + at - early + i] = level << 3; }
            }
            assert_eq!(accent(head, at as i64 * Edge::WAVE_MS), Some(fits));
            assert_eq!(heard(&a, &b, &s), fits);
        }
    }

    #[test]
    fn a_louder_old_backbeat_keeps_the_old_count() {
        let (a, mut b, s) = pair();
        let old_beat = PERIOD / 3;
        let head = b.head.as_mut().unwrap();
        head.waveform = vec![REST; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
        for pass in 0..2 { hit(head, pass * PERIOD + old_beat, 23); }
        let snare = |level| { let mut a = a.clone(); hit(a.tail.as_mut().unwrap(), CUE + old_beat, level); a };
        assert!(heard(&snare(23), &b, &s));
        assert!(!heard(&snare(26), &b, &s));
    }

    #[test]
    fn a_pivot_accepts_any_subdivision_both_songs_play() {
        let (a, b, s) = pair();
        // Straight halves of the new pulse, and a lighter swing than triplets.
        for offset in [PULSE / 2, 3 * PULSE / 5] {
            let mut a = a.clone();
            hit(a.tail.as_mut().unwrap(), CUE + offset, 22);
            let with = |late| {
                let mut b = b.clone();
                let head = b.head.as_mut().unwrap();
                head.waveform = vec![REST; Edge::LEVELS * Edge::WAVE_PER_LEVEL];
                hit(head, offset, 22);
                hit(head, PERIOD + offset + late, 22);
                b
            };
            assert!(heard(&a, &with(0), &s));
            assert!(!heard(&a, &with(60), &s));
            assert!(!heard(&a, &b, &s));
        }
    }

    #[test]
    fn the_seam_adds_no_second_downbeat() {
        let (mut a, mut b, s) = straight();
        b.head.as_mut().unwrap().waveform.clear();
        let start = (CUE / Edge::WAVE_MS) as usize;
        let wave = &mut a.tail.as_mut().unwrap().waveform;
        wave[start] = REST;
        wave[start + 1] = 23 << 3;
        assert!(heard(&a, &b, &s));
        // The next downbeat came early and landed inside the slice.
        hit(a.tail.as_mut().unwrap(), 60_000 - 40, 23);
        assert!(!heard(&a, &b, &s));
        // The same hit before the first downbeat makes it a grace note.
        a.tail.as_mut().unwrap().waveform[start - 2] = 23 << 3;
        assert!(heard(&a, &b, &s));
    }

    #[test]
    fn an_assumed_meter_cannot_be_regrouped() {
        let (mut a, b, s) = pair();
        a.beats_per_bar = 0;
        assert!(!heard(&a, &b, &s));
        a.outro_beats_per_bar = 4;
        assert!(heard(&a, &b, &s));
        let (mut a, b, s) = straight();
        a.beats_per_bar = 0;
        assert!(heard(&a, &b, &s));
    }

    /// The planner fuzz has no envelopes, so it never gets this far.
    #[test]
    fn damaged_envelopes_never_panic() {
        let mut r = crate::automix::eval::Rng(0x9E37_79B9_7F4A_7C15);
        for (a, b, s) in [pair(), straight()] {
            for _ in 0..500 {
                let (mut a, mut b) = (a.clone(), b.clone());
                let head = &mut b.head.as_mut().unwrap().waveform;
                *head = (0..r.bits() % 200).map(|_| r.bits() as u8).collect();
                // Keep the pulses, or the loop is refused before the groove is read.
                for v in &mut a.tail.as_mut().unwrap().waveform { if *v == REST && r.bits().is_multiple_of(8) { *v = r.bits() as u8; } }
                options(&a, &b, &s);
            }
        }
    }

    /// Two songs at `period` ms a bar, their cues `shift` and `enter` ms
    /// past a step of their envelopes. The offbeats come `offset` after each
    /// beat, on the new deck `late` ms more in the passes picked.
    fn offbeat_pair(period: i64, beats: i64, (shift, enter): (i64, i64), offset: i64, late: i64, passes: [bool; 2]) -> (TrackAnalysis, TrackAnalysis, AutoMixSettings) {
        let (mut a, mut b, s) = pair();
        let start = (DURATION - period - 40) / Edge::WAVE_MS * Edge::WAVE_MS + shift;
        (a.silence_end_ms, a.outro_bars[0].start_ms) = (start + period, start);
        a.outro_beats = (0..=beats).map(|i| Beat { at_ms: start + i * period / beats, sure: true, downbeat: i % 4 == 0 }).collect();
        (b.silence_start_ms, b.drop_ms) = (enter, enter + 2 * period);
        for (i, x) in (0..).zip(&mut b.intro_beats) { x.at_ms = enter + i * period / 4; }
        for (i, x) in (0..).zip(&mut b.intro_bars) { x.start_ms = enter + i * period; }
        let (tail, head) = (a.tail.as_mut().unwrap(), b.head.as_mut().unwrap());
        tail.waveform.fill(REST);
        head.waveform = tail.waveform.clone();
        for i in 0..4 { for at in [0, offset] { hit(tail, start - (DURATION - 60_000) + i * period / 4 + at, 23); } }
        for i in 0..8 {
            let late = if passes[i as usize / 4] { late } else { 0 };
            for at in [0, offset + late] { hit(head, enter + i * period / 4 + at, 23); }
        }
        (a, b, s)
    }

    /// Every hit has to be judged where it is heard, wherever the two cues
    /// fall between the steps of their envelopes.
    #[test]
    fn hits_are_compared_on_the_clocks_they_play_on() {
        use crate::automix::mixer::deck_source_ms;
        const BAR: i64 = 1_990;
        for (beats, cues) in [3, 4].into_iter().flat_map(|n| (0..49).map(move |i| (n, (i / 7 * 3, i % 7 * 3)))) {
            // The first of these comes less than 100 ms into the new file.
            for (offset, late) in [BAR / 24, BAR / 8].into_iter().flat_map(|x| [-10, 0, 10, 60].map(|late| (x, late))) {
                for pass in 0..2 {
                    let (a, b, s) = offbeat_pair(BAR, beats, cues, offset, late, [pass == 0, pass == 1]);
                    let plans = options(&a, &b, &s);
                    assert_eq!(plans.is_empty(), late == 60, "{beats} beats, cues {cues:?}, {offset} ms and {late} in pass {pass}");
                    let Some(p) = plans.first() else { continue };
                    let into = BAR / 4 + offset;
                    let heard = [false, true].map(|incoming| deck_source_ms(p, incoming, (p.in_delay_ms + pass * BAR + into) as f64).unwrap());
                    assert_eq!(heard, [(a.outro_beats[0].at_ms + into) as f64, (cues.1 + pass * BAR + into) as f64]);
                }
            }
        }
    }
}
