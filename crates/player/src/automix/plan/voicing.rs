//! Schedule the lead and percussion independently of a chosen bass
//! handover. This uses the mixer's three bands, never presumed stems.

use super::{bar_beats, bar_ms, bridge, ear, moves};
use crate::types::{BandMove, DeckEq, Edge, TrackAnalysis, TransitionPlan, Window};

/// The middles are free to change owner in this interval. Read both
/// sources on their playback clocks. No part of either line may be
/// inside the EQ move, even if the beat grid calls it a pickup.
fn between_lines(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<Window> {
    let mut start = p.in_heard_ms();
    let mut end = p.out_fade_end_ms;
    let last = a.vocals.iter().map(|v| v.end_ms).max().unwrap_or(0).max(a.vocal_end_ms);
    if last > a.duration_ms { return None; }
    if last > p.out_start_ms {
        start = start.max(p.wall_of_out_heard((last - p.out_start_ms) as f64).ceil() as i64);
    }
    let first = b.vocals.iter().map(|v| v.start_ms)
        .chain((b.vocal_end_ms > b.vocal_start_ms).then_some(b.vocal_start_ms)).min();
    if let Some(first) = first {
        if first > b.duration_ms || first <= p.in_start_ms { return None; }
        end = end.min(p.wall_of_in_song((first - p.in_start_ms) as f64).floor() as i64);
    }
    if start >= end { return None; }
    // Timed lyrics can miss a response. Protect it even if it is
    // currently buried under the other record.
    for t in (p.in_heard_ms()..p.out_fade_end_ms).step_by(Edge::LEVEL_MS as usize) {
        let mid = (t + Edge::LEVEL_MS / 2) as f64;
        let x = p.out_start_ms as f64 + p.out_heard_ms(mid);
        let y = p.in_start_ms as f64 + p.in_sample_ms(mid);
        if moves::sings_over(a, a.tail.as_ref(), true, x, moves::LEAD_UNDER_DB)? { start = start.max(t + Edge::LEVEL_MS); }
        if moves::sings_over(b, b.head.as_ref(), false, y, moves::LEAD_UNDER_DB)? { end = end.min(t); }
        if end <= start { return None; }
    }
    Some(Window { start_ms: start, end_ms: end })
}

fn can_trade(p: &TransitionPlan) -> bool {
    p.kind.beat_matched() && p.out_eq.is_none() && p.in_eq.is_none() && p.mid_dip.is_none()
        && p.in_loop.is_none() && p.out_loop.is_none() && p.held_back.is_none() && p.out_unsung_from_ms.is_none()
        && p.roll.is_none() && p.vocal_duck.is_none() && p.in_low_pass.is_none() && p.in_high_pass.is_none()
}

/// Give the incoming band the last bar before the bass changes hands.
/// Only the outgoing middle recedes, so its kick and hats carry on.
pub(super) fn ease_band(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<TransitionPlan> {
    let swap = p.bass_swap?;
    if !can_trade(p) { return None; }
    let hit = swap.at_ms + swap.len_ms;
    let bar = (bar_ms(a) / p.out_ratio_at(hit as f64)).round() as i64;
    if !(1_000..=4_000).contains(&bar) || hit - bar < p.in_heard_ms() || hit > p.out_fade_end_ms { return None; }
    let window = Window { start_ms: hit - bar, end_ms: hit };
    if super::story::splits(p, a, b, window) { return None; }
    let last = a.vocals.iter().map(|v| v.end_ms).max().unwrap_or(0).max(a.vocal_end_ms);
    // The cut stays on through a faint tail. Check that whole stretch
    // on the recording, including responses missing from timed lyrics.
    let at = |t: i64| p.out_start_ms + p.out_heard_ms(t as f64).floor() as i64;
    let start = at(window.start_ms);
    let end = p.out_start_ms + p.out_heard_ms(p.out_heard_until_ms()).ceil() as i64;
    if last > start { return None; }
    for t in (start..end).step_by(Edge::LEVEL_MS as usize) {
        if moves::sings_over(a, a.tail.as_ref(), true, t as f64, moves::LEAD_UNDER_DB)? { return None; }
    }
    // Both bands must be audible through their faders halfway through the bar.
    let mid = hit - bar / 2;
    let old = bridge::Levels::ending(a, a.tail.as_ref()?.part(ear::BAND));
    let new = bridge::Levels::starting(b.head.as_ref()?.part(ear::BAND));
    let [x, y] = ear::faders(p, 1.0)(mid as f64);
    let incoming = p.in_start_ms + p.in_sample_ms(mid as f64) as i64;
    let audible = |db: f32, lufs: f32, gain: f64| f64::from(db - lufs) + 20.0 * gain.log10() >= -12.0;
    if !audible(old.db(at(mid) - 400, 4)?, a.lufs, x[1]) || !audible(new.db(incoming - 400, 4)?, b.lufs, y[1]) { return None; }
    let mut plan = p.clone();
    plan.out_eq = Some(DeckEq { mid: Some(BandMove { window, db: -6.0 }), ..Default::default() });
    plan.takeover_ms = bridge::takeover(&plan, a, b).or(p.takeover_ms);
    plan.reason += ", old band recedes before bass";
    Some(plan)
}

/// Move the new riff before or after the bass. Trade the treble on
/// the opposite side so there is always a drummer in front.
pub(super) fn variations(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, mut offer: impl FnMut(TransitionPlan)) {
    let Some(swap) = p.bass_swap else { return };
    if !can_trade(p) || p.out_tail.is_some() { return; }
    let hit = swap.at_ms + swap.len_ms;
    let beat = (bar_ms(a) / bar_beats(a) as f64 / p.out_ratio_at(hit as f64)).round() as i64;
    if !(250..=1_000).contains(&beat) || hit - p.in_heard_ms() < beat || p.out_fade_end_ms - hit < beat { return; }
    let Some(open) = between_lines(p, a, b) else { return };
    super::story::exchanges(p, a, b, open, &mut offer);
    if p.highs_in.is_some() || p.high_pass.is_some() || hit - p.in_heard_ms() < 4 * beat || p.out_fade_end_ms - hit < 4 * beat { return; }
    let early = Window { start_ms: hit - 3 * beat, end_ms: hit - beat };
    let late = Window { start_ms: hit + beat, end_ms: hit + 3 * beat };
    for (mid, high) in [(early, late), (late, early)] {
        if mid.start_ms < open.start_ms || mid.end_ms > open.end_ms || super::story::splits(p, a, b, mid) { continue; }
        // If a sweep has already started removing the old treble,
        // waiting for a later EQ exchange leaves neither drummer clear.
        if p.low_pass.is_some_and(|sweep| sweep.start_ms < high.end_ms) { continue; }
        // A frequency exchange has to be audible on BOTH decks. Don't
        // remove an instrument to make space for an empty channel.
        let at = (mid.start_ms + beat) as f64;
        let band = |out: bool| -> Option<bool> {
            let (time, levels, lufs) = if out {
                (p.out_start_ms + p.out_heard_ms(at) as i64, bridge::Levels::ending(a, a.tail.as_ref()?.part(ear::BAND)), a.lufs)
            } else {
                (p.in_start_ms + p.in_sample_ms(at) as i64, bridge::Levels::starting(b.head.as_ref()?.part(ear::BAND)), b.lufs)
            };
            Some(levels.db(time - 400, 4)? >= lufs - 12.0)
        };
        if band(true) != Some(true) || band(false) != Some(true) { continue; }
        let mut plan = p.clone();
        let eq = DeckEq { low: None, mid: Some(BandMove { window: mid, db: -9.0 }), high: Some(BandMove { window: high, db: -5.0 }) };
        plan.out_eq = Some(eq);
        plan.in_eq = Some(eq);
        plan.takeover_ms = bridge::takeover(&plan, a, b).or(p.takeover_ms);
        plan.reason += if mid.end_ms < hit { ", riff before bass" } else { ", percussion before bass" };
        offer(plan);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BarProfile, BassSwap, TransitionKind, VocalSpan};

    #[test]
    fn exchange_the_band_around_the_bass_only_between_complete_lines() {
        let n = Edge::LEVELS;
        let mut parts = vec![32; 4 * n];
        parts[ear::VOICE * n..].fill(120);
        let edge = Edge { levels: vec![30; n], parts, ..Default::default() };
        let mut a = TrackAnalysis { duration_ms: 120_000, bpm: 120.0, lufs: -12.0, tail: Some(edge.clone()), ..Default::default() };
        let mut b = TrackAnalysis { duration_ms: 120_000, lufs: -12.0, head: Some(edge), ..Default::default() };
        let mut p = super::super::blank(TransitionKind::BeatMatched, 108_000, 0, 12_000, String::new());
        p.bass_swap = Some(BassSwap { at_ms: 5_500, len_ms: 500, cut_hz: 200.0 });
        let times = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut times = Vec::new();
            variations(&p, a, b, |v| {
                assert_eq!(v.in_eq, v.out_eq);
                assert_eq!(v.bass_swap, p.bass_swap);
                let eq = v.in_eq.unwrap();
                times.push((eq.mid.unwrap().window.start_ms, eq.high.unwrap().window.start_ms));
            });
            times
        };
        assert_eq!(times(&a, &b), [(4_500, 6_500), (6_500, 4_500)]);
        let mut filtered = p.clone();
        filtered.low_pass = Some(super::super::low_pass(6_000, 12_000, 1_200.0));
        let mut windows = Vec::new();
        variations(&filtered, &a, &b, |v| windows.push(v.in_eq.unwrap().high.unwrap().window.end_ms));
        assert_eq!(windows, [5_500]);
        a.vocals.push(VocalSpan { start_ms: 106_000, end_ms: 113_200 });
        a.tail.as_mut().unwrap().parts[ear::VOICE * n + n - 55] = 32;
        assert_eq!(times(&a, &b), [(6_500, 4_500)]);
        b.vocals.push(VocalSpan { start_ms: 7_000, end_ms: 10_000 });
        assert!(times(&a, &b).is_empty());
        a.vocals.clear();
        assert_eq!(times(&a, &b), [(4_500, 6_500)]);
        // A phrase known from elsewhere in the song keeps its middle
        // from its first beat to its last.
        b.vocals.clear();
        let bars = |from: i64| -> Vec<BarProfile> { (0..5).map(|i| BarProfile { start_ms: from + 2_000 * i, reprise: i == 0, ..Default::default() }).collect() };
        b.intro_bars = bars(6_000);
        assert_eq!(times(&a, &b), [(4_500, 6_500)]);
        b.intro_bars.clear();
        a.outro_bars = bars(106_000);
        assert_eq!(times(&a, &b), [(6_500, 4_500)]);
        a.outro_bars[0].reprise = false;
        assert_eq!(times(&a, &b), [(4_500, 6_500), (6_500, 4_500)]);
        b.head.as_mut().unwrap().parts[ear::BAND * n..(ear::BAND + 1) * n].fill(120);
        assert!(times(&a, &b).is_empty());
    }
}
