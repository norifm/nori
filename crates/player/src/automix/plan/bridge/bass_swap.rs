use super::balance::{heard, power_of};
use super::entry::{bass_fraction, out_bass};
use super::response::ARRIVES_DB;
use super::singers::side_by_side;
use super::super as plan;
use super::{Levels, STEP};
use crate::types::{BassSwap, TrackAnalysis, TransitionPlan};

/// An opening with a bass of its own takes it over before the landing, on a bar two, four or eight sooner, where the two
/// songs are then heard side by side for longer: whole against an old song without its bass, instead of the other way
/// round to the end.
pub(in super::super) fn swap_sooner(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap.filter(|_| m.kind.beat_matched() && m.opening.is_none()) else { return };
    let (Some(tail), Some(head)) = (Levels::outro(a), b.head.as_ref()) else { return };
    let head = Levels { start: 0, data: &head.levels };
    let bar = plan::bar_ms(b);
    let lands = m.in_song_ms((swap.at_ms + swap.len_ms) as f64);
    let up = m.in_fade_end_ms.max(m.in_heard_ms());
    let len = (bar.round() as i64).max(STEP);
    // Each moment is heard by itself, so one pass serves the whole mix and the part up to the landing.
    let pass = |m: &TransitionPlan| {
        let mut all = heard(m, a, b, m.duration_ms.max(swap.at_ms))?;
        let side = side_by_side(&all[..all.partition_point(|x| x.0 < m.duration_ms)], a, b);
        all.truncate(all.partition_point(|x| x.0 < swap.at_ms));
        Some((side, all))
    };
    let (side, whole) = pass(m).unzip();
    let mut best = (side.unwrap_or(0.0) + SOONER_WORTH_S, swap);
    for bars in SOONER_SWAPS {
        let at = m.wall_of_in_song(lands - bars * bar).round() as i64 - swap.len_ms;
        if at < up {
            break;
        }
        // Its bass against the one it takes the place of, up to the landing: a hole there is worse than a hum over it.
        // Bar by bar: over all of them together, a loud last one hides that the first have none.
        let thin = |from: i64| {
            let (mut old, mut new) = (0.0, 0.0);
            for t in (from..swap.at_ms.min(from + len)).step_by(STEP as usize) {
                let (x, y) = (m.out_start_ms + m.out_heard_ms(t as f64) as i64, m.in_start_ms + m.in_sample_ms(t as f64) as i64);
                old += tail.power(x).unwrap_or(0.0) * out_bass(a, x);
                new += head.power(y).unwrap_or(0.0) * bass_fraction(b, y).unwrap_or(0.0);
            }
            new < old * power_of(-THIN_BASS_DB)
        };
        if (at + swap.len_ms..swap.at_ms - len / 2).step_by(len as usize).any(thin) {
            continue;
        }
        m.bass_swap = Some(BassSwap { at_ms: at, ..swap });
        // Where its bass comes in is the landing, whatever the bars said: a bar later the old one is still on top of it.
        let low = |from: i64| -> f64 { (0..5).map(|i| m.in_start_ms + m.in_sample_ms((from + i * STEP) as f64) as i64).map(|y| head.power(y).unwrap_or(0.0) * bass_fraction(b, y).unwrap_or(0.0)).sum() };
        let arrives = low(at + swap.len_ms + STEP) > low(at - 6 * STEP) * power_of(ARRIVES_DB);
        let (side, now) = pass(m).unzip();
        let side = side.unwrap_or(0.0) + if bars == 1.0 && arrives { SOONER_WORTH_S + 1.0 } else { 0.0 };
        // Taken from a song at full level for one still quiet, the bass leaves a hole.
        let sinks = whole.as_ref().zip(now).map_or(0.0, |(whole, now)| {
            let loud = |x: &(i64, f64, f64)| 10.0 * (power_of(x.1 as f32) + power_of(x.2 as f32)).log10();
            let sunk: Vec<f64> = whole.iter().zip(&now).filter(|(x, _)| x.0 >= at + swap.len_ms).map(|(x, y)| (loud(x) - loud(y)).clamp(0.0, 12.0)).collect();
            sunk.iter().sum::<f64>() / sunk.len().max(1) as f64
        });
        if side > best.0 && sinks <= SOONER_SINKS_DB {
            best = (side, BassSwap { at_ms: at, ..swap });
        }
    }
    m.bass_swap = Some(best.1);
}

/// The same for a mix that shares no beat: once the old song has no bass left, the next one's is not kept waiting. Two
/// songs without any are a hole, however loud the one was mastered.
pub(in super::super) fn swap_once_free(m: &mut TransitionPlan, a: &TrackAnalysis) {
    let Some(swap) = m.bass_swap.filter(|_| !m.kind.beat_matched()) else { return };
    let Some(tail) = Levels::outro(a) else { return };
    let bass = |t: i64| {
        let x = m.out_start_ms + if t < 0 { t } else { m.out_heard_ms(t as f64) as i64 };
        tail.power(x).unwrap_or(0.0) * out_bass(a, x)
    };
    let mean = |from: i64, steps: i64| (0..steps).map(|i| bass(from + i * STEP)).sum::<f64>() / steps as f64;
    let gone = mean(-BASS_BEFORE_STEPS * STEP, BASS_BEFORE_STEPS) * power_of(-FREE_BASS_DB);
    let free = (0..).map(|i| swap.at_ms - i * STEP).take_while(|&t| t >= m.in_heard_ms() && mean(t, 5) <= gone).last();
    if let Some(at_ms) = free.filter(|t| swap.at_ms - t >= FREE_LEAST_MS) {
        m.bass_swap = Some(BassSwap { at_ms, len_ms: swap.len_ms.min(FREE_LEAST_MS), ..swap });
    }
}

/// Before the mix, steps its bass is measured over; how far under that it is gone, dB; and for how long at least, ms.
const BASS_BEFORE_STEPS: i64 = 80;
const FREE_BASS_DB: f32 = 9.0;
const FREE_LEAST_MS: i64 = 1_000;

const SOONER_SWAPS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
const SOONER_WORTH_S: f64 = 1.0;
/// How much quieter the mix may be for it up to the landing, dB.
const SOONER_SINKS_DB: f64 = 2.5;
const THIN_BASS_DB: f32 = 5.0;
