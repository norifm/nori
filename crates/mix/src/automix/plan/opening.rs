//! Make room for a singer still present when the next stream opens.
//! The outgoing song is already in memory. Keep its samples, clock and fade.
use super::{bar_ms, bridge, ear, sings_before, warp, CLASH_LEAST_S, LOOP_SEAM_MS, MAX_IN_LOOPED_BARS, MAX_IN_REPEATS, MIN_FADE_MS};
use crate::automix::mixer;
use crate::types::{Part, TrackAnalysis, TransitionPlan};

/// Prepare one alternative for a leveled DJ mix with an instrumental loop.
/// Only the player knows whether the incoming singer will still be there.
pub fn sung_opening(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
    // Only an instrumental slice can be extended. A protected pickup
    // still belongs to the last pass of the original arrangement.
    if m.loop_pickup.is_some() { return None; }
    let mut slice = m.in_loop?;
    let until = m.held_back.filter(|h| h.part == Part::Voice && h.db < 0.0)?.at_ms;
    let mut swap = m.bass_swap?;
    let pickup = b.vocal_start_ms as f64 - m.in_start_ms as f64;
    if !m.kind.beat_matched() || !m.in_rates.is_empty() || m.bend.is_some()
        || !(1..=m.duration_ms.min(60_000)).contains(&slice.ms) || !(1..=MAX_IN_REPEATS).contains(&i64::from(slice.repeats))
        || sings_before(b, m.in_start_ms as f64 + (slice.ms + LOOP_SEAM_MS) as f64 * m.tempo_ratio) {
        return None;
    }
    if m.out_unsung_from_ms.is_some() || m.out_loop.is_some() || m.in_eq.is_some() || m.out_eq.is_some()
        || m.vocal_duck.is_some() || m.opening.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some()
        || m.mid_dip.is_some() || m.roll.is_some() || m.brake.is_some() || m.echo.is_some() || m.reverb.is_some()
        || pickup < MIN_FADE_MS as f64 || b.vocal_end_ms <= b.vocal_start_ms || m.in_gain_db != 0.0 {
        return None;
    }

    // Delay the opening by whole bars until the first word clears the hold.
    // The landing and its gain changes move with it. Fill as much as possible
    // of the wait with the same instrumental bars, within the usual limits.
    let mut p = m.clone();
    p.held_back = None;
    let mut straight = TransitionPlan { in_loop: None, ..p.clone() };
    let bar = bar_ms(b);
    let first = straight.wall_of_in_song(pickup) + p.repeats_ms() as f64;
    if first >= until as f64 { return None; }
    let bars = ((p.in_played_ms(until as f64) - p.in_played_ms(first)) / bar).ceil();
    let shift = (straight.wall_of_in_song(bars * bar) - p.in_delay_ms as f64).round() as i64;
    let hand = swap.at_ms + swap.len_ms + shift;
    if shift < MIN_FADE_MS || hand > m.out_fade_end_ms || hand >= m.duration_ms { return None; }
    let extra = (shift / slice.ms).min(MAX_IN_REPEATS - i64::from(slice.repeats));
    slice.repeats += extra as i32;
    p.in_loop = Some(slice);
    if p.repeats_ms() as f64 * p.tempo_ratio > MAX_IN_LOOPED_BARS as f64 * bar + 1.0 { return None; }
    straight.in_delay_ms += m.repeats_ms() + shift;
    p.in_delay_ms = straight.in_delay_ms - p.repeats_ms();
    if p.in_delay_ms < m.in_delay_ms || p.wall_of_in_song(pickup) < until as f64 { return None; }
    if p.in_delay_ms > p.in_fade_start_ms {
        let rise = (p.in_fade_end_ms - p.in_fade_start_ms).min(p.wall_of_in_song(pickup) as i64 - p.in_delay_ms - 200);
        if rise < MIN_FADE_MS || p.in_delay_ms + rise > hand { return None; }
        p.in_fade_start_ms = p.in_delay_ms;
        p.in_fade_end_ms = p.in_delay_ms + rise;
    }
    let beats = warp::Kept::of(a, b);
    if warp::under_loop(&p, &beats.out, &beats.inc)? == 0 { return None; }
    if !warp::entrance_holds(&straight, &beats, hand as f64) { return None; }
    swap.at_ms += shift;
    p.bass_swap = Some(swap);
    p.takeover_ms = Some(hand);
    // The treble already comes up with the outgoing low-pass sweep.
    // Moving it with the bass would leave both decks muffled.
    if let Some(h) = &mut p.high_pass {
        h.start_ms += shift;
        h.end_ms += shift;
        if h.end_ms > p.duration_ms { return None; }
    }
    if let Some(h) = &mut p.noise {
        h.window.start_ms += shift;
        h.window.end_ms += shift;
        if h.window.end_ms > p.duration_ms { return None; }
    }
    if let Some(mut ride) = p.fader_ride.filter(|r| !r.outgoing) {
        if ride.approach.is_some() || ride.db <= 0.0 { return None; }
        ride.window.start_ms += shift;
        ride.window.end_ms += shift;
        if ride.window.end_ms > p.duration_ms { return None; }
        // An extended run-up can leave the recording fading alone. No more
        // than twice the opening's power, leaving 8 dB for each block's crest.
        let levels = bridge::Levels::intro(b)?;
        let mut lift = (ride.db + 3.0).min(mixer::RIDE_MOST_DB);
        for t in (p.in_heard_ms()..ride.window.start_ms).step_by(200) {
            lift = lift.min(-8.0 - levels.db(p.in_start_ms + p.in_sample_ms(t as f64) as i64, 1)?);
        }
        ride.db = lift.max(ride.db);
        p.fader_ride = Some(ride);
        // Keep the boosted accompaniment behind the last line. At the
        // center of the vocal band, keep at least half the amplitude.
        let (_, mut duck) = mixer::duck(m)?;
        duck.db = duck.db.max(-6.0);
        p.vocal_duck = Some(duck);
    }

    if ear::first_line_cost(&p, a, b) > 0.0 { return None; }
    let ear = ear::Ear::of(a, b)?;
    // The filter's depth depends on the voice. Require a win even at
    // the extremes, from a voice out of band to one at its center.
    for depth in [4.5, 0.0, -f64::from(super::SECOND_VOICE_DB)] {
        let old = ear.audible(m, depth);
        let new = ear.audible(&p, depth);
        if new.voices_s + CLASH_LEAST_S > old.voices_s || new.cost() >= old.cost()
            || new.cut_s > old.cut_s || new.dip_db < old.dip_db.min(-6.0)
            || new.lull_s > old.lull_s.max(3.0) || new.no_bass_s > old.no_bass_s.max(3.0) {
            return None;
        }
    }
    p.reason = format!("beat-matched, landing delayed by {shift} ms for the last line");
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BassSwap, Beat, Edge, HeldBack, InLoop, TransitionKind};

    fn fixture() -> (TrackAnalysis, TrackAnalysis, TransitionPlan) {
        let edge = |sung: std::ops::Range<usize>| {
            let mut parts = vec![48; Edge::LEVELS * 4];
            for (i, v) in parts[Edge::LEVELS * 3..].iter_mut().enumerate() {
                *v = if sung.contains(&i) { 34 } else { 200 };
            }
            Some(Edge { parts, ..Edge::default() })
        };
        let beats = |at: i64| (0_i64..60).map(|i| Beat { at_ms: at + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -14.0, vocal_end_ms: 52_000, tail: edge(0..260), outro_beats: beats(30_000), ..Default::default() };
        let b = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -14.0, vocal_start_ms: 7_900, vocal_end_ms: 58_000, head: edge(40..290), intro_beats: beats(0), ..Default::default() };
        let m = TransitionPlan {
            in_loop: Some(InLoop { ms: 4_000, repeats: 2 }),
            in_fade_start_ms: 4_000, in_fade_end_ms: 10_000,
            out_fade_start_ms: 22_000, out_fade_end_ms: 28_000,
            bass_swap: Some(BassSwap { at_ms: 15_900, len_ms: 100, cut_hz: 180.0 }),
            held_back: Some(HeldBack { part: Part::Voice, from_ms: 7_000, at_ms: 22_100, db: -60.0 }),
            ..super::super::blank(TransitionKind::BeatMatched, 30_000, 0, 28_000, String::new())
        };
        (a, b, m)
    }

    #[test]
    fn the_whole_opening_waits_for_the_line_without_moving_the_ending() {
        let (a, b, m) = fixture();
        let ear = ear::Ear::of(&a, &b).unwrap();
        assert!(ear.audible(&m, 7.0).voices_s > 1.0);
        let q = sung_opening(&m, &a, &b).unwrap();
        assert_eq!(q.in_loop, Some(InLoop { ms: 4_000, repeats: 3 }));
        assert_eq!(q.in_delay_ms, 4_000);
        assert!(q.held_back.is_none());
        assert_eq!((q.out_start_ms, q.out_held_ms(), q.out_fade_start_ms, q.out_fade_end_ms), (m.out_start_ms, m.out_held_ms(), m.out_fade_start_ms, m.out_fade_end_ms));
        assert_eq!(q.in_start_ms, m.in_start_ms);
        assert!(q.wall_of_in_song(b.vocal_start_ms as f64) > (a.vocal_end_ms - q.out_start_ms) as f64);
        assert_eq!(ear.hear(&q).voices_s, 0.0);
    }

    #[test]
    fn the_lift_waits_for_the_landing_and_the_filter_leaves_the_first_word_alone() {
        use crate::types::{FaderRide, Window};

        let (a, mut b, mut m) = fixture();
        b.head.as_mut().unwrap().levels = vec![48; Edge::LEVELS];
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, db: 3.5,
            window: Window { start_ms: 15_900, end_ms: 16_500 },
        });
        let q = sung_opening(&m, &a, &b).unwrap();
        let ride = q.fader_ride.unwrap();
        assert_eq!(ride.window, Window { start_ms: 23_900, end_ms: 24_500 });
        assert_eq!(ride.db, 6.5);
        let duck = q.vocal_duck.unwrap();
        assert_eq!((duck.db, duck.until_ms), (-6.0, m.held_back.unwrap().at_ms));
        assert!(q.wall_of_in_song(b.vocal_start_ms as f64) > duck.until_ms as f64);
    }

    #[test]
    fn no_extension_through_a_word_or_past_the_mix_or_without_a_lock() {
        let (a, b, m) = fixture();
        assert!(sung_opening(&m, &a, &TrackAnalysis { vocal_start_ms: 4_025, ..b.clone() }).is_none());
        assert!(sung_opening(&TransitionPlan { in_loop: None, ..m.clone() }, &a, &b).is_none());
        let loop_pickup = Some(crate::types::LoopPickup { cue_ms: 0, slice_ms: 4_000, tempo_ratio: 1.0 });
        assert!(sung_opening(&TransitionPlan { loop_pickup, ..m.clone() }, &a, &b).is_none());
        let in_loop = Some(InLoop { ms: i64::MAX, repeats: 2 });
        assert!(sung_opening(&TransitionPlan { in_loop, ..m.clone() }, &a, &b).is_none());
        assert!(sung_opening(&TransitionPlan { held_back: None, ..m.clone() }, &a, &b).is_none());
        assert!(sung_opening(&TransitionPlan { out_fade_end_ms: 21_000, ..m.clone() }, &a, &b).is_none());
        assert!(sung_opening(&m, &TrackAnalysis { outro_beats: vec![], ..a }, &b).is_none());
    }
}
