use super::entry::{bass_fraction, bass_remaining, left_without_bass, left_without_bass_at, out_bass};
use super::singers::{BASS_GONE, VOICE_SHARE};
use super::super as plan;
use super::{Levels, STEP};
use crate::automix::mixer::{deck_gains, LIFT_RELEASE_MS};
use crate::types::{DeckEq, FaderRide, Part, TrackAnalysis, TransitionPlan, Window};

/// How far under the outgoing song the incoming one may be, dB, and still stand in for what an effect takes from it.
const STANDS_IN_DB: f64 = -7.0;

/// An effect takes the outgoing song's highs or its bass away to make room for the incoming song's. Where that one is
/// still too quiet to put anything in their place, the mix is only muffled or thin: the effect then waits until it is
/// there, or is left out. Rows without levels keep their effects.
pub(in super::super) fn wait_for_the_next(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let (Some(tail), Some(head)) = (Levels::outro(a), b.head.as_ref()) else { return };
    let head = Levels { start: 0, data: &head.levels };
    // The incoming song against the outgoing one as their faders have them, over a second around `t`; of the lows, by
    // the incoming song's measured share and half of the outgoing one.
    let stands = |m: &TransitionPlan, t: i64, lows: bool| -> bool {
        let gains = deck_gains(m);
        let (mut out, mut inc) = (0.0, 0.0);
        for i in -2..=2 {
            let t = (t + i * STEP) as f64;
            let entry = m.in_start_ms + m.in_sample_ms(t) as i64;
            let (x, y) = gains(t);
            let Some(level) = head.power(entry) else { return true };
            out += x * x * tail.power(m.out_start_ms + m.out_heard_ms(t) as i64).unwrap_or(0.0) * if lows { 0.5 } else { 1.0 };
            inc += y * y * level * if lows { bass_fraction(b, entry).unwrap_or(0.5) } else { 1.0 };
        }
        inc >= out * 10f64.powf(STANDS_IN_DB / 10.0)
    };
    // From where on it does until the mix is over, or for the lows, for a bar.
    let bar = plan::bar_ms(a).round() as i64;
    let from = |m: &TransitionPlan, start: i64, step: i64, lows: bool| {
        let step = step.max(STEP);
        let mut at = None;
        let mut t = start;
        while t < m.duration_ms {
            match (stands(m, t, lows), at) {
                (true, None) => at = Some(t),
                (true, Some(since)) if lows && t - since >= bar => return at,
                (false, Some(_)) => at = None,
                _ => {}
            }
            t += step;
        }
        at
    };
    if let Some(eq) = &m.out_eq {
        let keep = (eq.high.is_none_or(|h| stands(m, h.window.end_ms, false)), eq.low.is_none_or(|l| stands(m, l.window.end_ms + bar, false)));
        let eq = DeckEq { high: eq.high.filter(|_| keep.0), low: eq.low.filter(|_| keep.1), ..*eq };
        m.out_eq = (eq != DeckEq::default()).then_some(eq);
    }
    // A build is worth its thin bars for what lands after it.
    if m.high_pass.is_some_and(|h| !stands(m, (h.end_ms + 600).min(m.duration_ms - STEP), false)) {
        (m.high_pass, m.noise) = (None, None);
    }
    if let Some(mut lp) = m.low_pass {
        let start = from(m, lp.start_ms, STEP, false).filter(|t| lp.end_ms - t >= 1000);
        m.low_pass = start.map(|t| {
            lp.start_ms = t;
            lp
        });
    }
    if let Some(mut swap) = m.bass_swap {
        // On a bar of the mix, as it was placed.
        // Asked of the second after it: a kick that comes in on the swap was not there before.
        let after = swap.at_ms + swap.len_ms + 3 * STEP;
        let late = match from(m, after.min(m.duration_ms - STEP), bar, true) {
            Some(t) => (t - after).max(0),
            // Never while they are together: the one bass goes as its song does, and the other comes in then.
            None => (m.out_fade_end_ms.min(m.duration_ms) - swap.at_ms - swap.len_ms).max(0),
        };
        swap.at_ms += late;
        swap.len_ms = swap.len_ms.min(m.duration_ms - swap.at_ms).max(1);
        m.bass_swap = Some(swap);
    }
}

/// The incoming song is held back (its bass, its drums, its highs, its fader) under the outgoing one. Once that one has
/// gone quiet by itself there is nothing left to hold it back for, and it is only muffled: it opens then, by whole bars
/// of its own, though not over the last words.
pub(in super::super) fn open_once_alone(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let (Some(tail), Some(head)) = (Levels::outro(a), b.head.as_ref()) else { return };
    let head = Levels { start: 0, data: &head.levels };
    // From where it is alone; `left` of the outgoing song counted by what the swap leaves of it, or whole: the swap itself
    // is no reason to swap sooner.
    let alone = |m: &TransitionPlan, left: bool| {
        let (gains, clocks) = (deck_gains(m), m.clocks());
        let words = if a.vocal_end_ms > m.out_start_ms { m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64) as i64 } else { 0 };
        // Backwards while the incoming song, whole, is the louder of the two over a second.
        let leads = |t: i64| {
            let (mut out, mut inc) = (0.0, 0.0);
            for i in -2..=2 {
                let t = (t + i * STEP) as f64;
                let at = m.out_start_ms + clocks.out_heard_ms(t) as i64;
                out += gains(t).0.powi(2) * if left { left_without_bass_at(m, a, t, at) } else { 1.0 } * tail.power(at).unwrap_or(0.0);
                inc += head.power(m.in_start_ms + clocks.in_sample_ms(t) as i64).unwrap_or(0.0);
            }
            inc >= out * 10f64.powf(ALONE_DB / 10.0)
        };
        let first = m.in_heard_ms().max(words);
        let mut t = m.duration_ms;
        while t - STEP >= first && leads(t - STEP) {
            t -= STEP;
        }
        t
    };
    let bar = plan::bar_ms(b).round().max(1.0) as i64;
    let (whole, alone) = (alone(m, false), alone(m, true));
    // Whole bars from `at` back to where it is alone.
    let sooner = |at: i64, alone: i64| (at - alone).max(0) / bar * bar;
    if let Some(d) = m.held_back.as_mut().filter(|d| d.part == Part::Drums) {
        d.at_ms -= sooner(d.at_ms, whole);
    }
    if let Some(s) = &mut m.bass_swap {
        s.at_ms = (s.at_ms - sooner(s.at_ms + s.len_ms, whole)).max(0);
    }
    let heard = m.in_heard_ms();
    for s in [&mut m.in_high_pass, &mut m.in_low_pass].into_iter().flatten() {
        let by = sooner(s.end_ms, alone);
        s.end_ms -= by;
        s.start_ms = (s.start_ms - by).max(heard).min(s.end_ms - 1);
    }
    // Up within a bar of being alone.
    m.in_fade_end_ms = m.in_fade_end_ms.min((alone + bar).max(m.in_fade_start_ms + 300));
}

/// How far over the outgoing song the incoming one is when it leads, dB.
const ALONE_DB: f64 = 3.0;

/// Two quiet ends over each other also leave a hole, whatever the faders do: from this far under the songs around them,
/// dB, at this share of what a hole made by the faders costs. Another place to meet may have one of them play on.
const BOTH_QUIET_DB: f64 = 4.0;
const BOTH_QUIET: f64 = 0.5;

/// How far and how long a mix sinks under both its songs, dB times seconds: a next song that comes in too late for an
/// ending already dying, or two faders down at once. Three dB of it is a crossfade's own. None without levels.
pub(in super::super) fn sag(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let loud = |power: f64| 10.0 * (power + 1e-9).log10();
    let mean = |levels: &Levels, from: i64, blocks: i64| levels.db(from, blocks).map(f64::from);
    let after = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let want = mean(&tail, m.out_start_ms - 8000, 40)?.min(mean(&head, after, 40).unwrap_or(f64::from(b.lufs)));
    let gains = deck_gains(m);
    let mut sunk = 0.0;
    for t in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = t as f64;
        // Past its recording's end a deck is silent.
        let out = tail.power(m.out_start_ms + m.out_heard_ms(t) as i64).unwrap_or(0.0);
        let entry = m.in_start_ms + m.in_sample_ms(t) as i64;
        let inc = head.power(entry).unwrap_or(0.0);
        let (x, y) = gains(t);
        let y = if t < m.in_delay_ms as f64 { 0.0 } else { y };
        // Without its bass a song is quieter by as much as the bass was of it.
        let bass = bass_fraction(b, entry).unwrap_or(0.5);
        let kept = if m.in_high_pass.is_some_and(|h| t < h.end_ms as f64) { 1.0 - bass } else { bass_remaining(m, t as i64, x, bass) };
        let short = loud(out.max(inc)).min(want) - loud(x * x * out * left_without_bass(m, a, t) + y * y * inc * kept) - 3.0;
        let both = want - loud(out.max(inc)) - BOTH_QUIET_DB;
        sunk += (short.clamp(0.0, 20.0) + BOTH_QUIET * both.clamp(0.0, 12.0)) * STEP as f64 / 1000.0;
    }
    Some(sunk)
}

/// After a loud song a quiet opening is a hole in the evening. A DJ turns it up and brings the gain back before the song
/// fills out by itself: by part of what is missing, as far as its peaks have room.
pub(in super::super) fn lift(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, style: crate::types::MixStyle) {
    if m.opening.is_some() {
        return;
    }
    let (Some(tail), Some(head)) = (Levels::outro(a), b.head.as_ref()) else { return };
    let head = Levels { start: 0, data: &head.levels };
    let song = |wall: i64| m.in_start_ms + m.in_song_ms(wall as f64) as i64;
    let end = m.duration_ms;
    // Both against their own loudness: the songs are leveled.
    let (Some(before), Some(after)) = (tail.db(m.out_start_ms - 8_000, 40), head.db(song(m.out_fade_end_ms.min(end)), 40)) else { return };
    let missing = (before - a.lufs).min(0.0) - (after - b.lufs) - LIFT_FREE_DB;
    if let Some(ride) = m.fader_ride {
        // A cut that eases a sudden entrance only deepens the hole when the band comes in no louder than what was playing.
        let hit = (song(m.in_heard_ms()) / STEP..song(ride.window.end_ms) / STEP).filter_map(|i| head.db(i * STEP, 4)).fold(f32::NEG_INFINITY, f32::max);
        if ride.outgoing || missing <= 0.0 || hit > before + LIFT_FREE_DB {
            return;
        }
    }
    // It fills out where a second of it is near the song's own level.
    let full = (song(end) / STEP..head.data.len() as i64).map(|i| i * STEP).find(|&t| head.db(t, 5).is_some_and(|db| db >= b.lufs - LIFT_FREE_DB));
    let last = end + full.map_or(LIFT_RELEASE_MS, |t| (t - song(end) - STEP).clamp(0, LIFT_RELEASE_MS));
    let from = m.out_fade_end_ms.clamp(m.in_heard_ms(), end);
    let loudest = (song(m.in_heard_ms()) / STEP..song(last) / STEP + 1).filter_map(|i| head.db(i * STEP, 1)).fold(f32::NEG_INFINITY, f32::max);
    let (share, most) = if style == crate::types::MixStyle::Dj { DJ_LIFT } else { (LIFT_SHARE, LIFT_DB) };
    let db = (share * missing).min(most).min(-LIFT_CREST_DB - loudest).min((last - from) as f32 / LIFT_MS_PER_DB);
    m.fader_ride = None;
    if db < 1.0 {
        return;
    }
    // Held while the ear still has the last song, then let go over what is left.
    let start = from + ((last - from) - (db * LIFT_MS_PER_DB) as i64).clamp(0, 2_000);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: start.min(end), end_ms: last }, db });
}

/// What each song is heard at through `m`, every [`STEP`]: (ms into it, the outgoing one, the incoming one), dB, with the
/// faders, the gain rides and the bass each has. None without levels.
pub(super) fn heard(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, to: i64) -> Option<Vec<(i64, f64, f64)>> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let (gains, clocks) = (deck_gains(m), m.clocks());
    let loud = |power: f64| 10.0 * (power + 1e-9).log10();
    Some((STEP / 2..to).step_by(STEP as usize).map(|t| {
        let wall = t as f64;
        let entry = m.in_start_ms + clocks.in_sample_ms(wall) as i64;
        let (x, y) = if t < m.duration_ms { gains(wall) } else { (0.0, 1.0) };
        // Counted for a little less than measured: the cut has a slope, and what is left is turned up by this.
        let bass = bass_fraction(b, entry).unwrap_or(0.5).min(BASS_GONE);
        let at = m.out_start_ms + clocks.out_heard_ms(wall) as i64;
        // Its mids and highs let down ([`present`]) leave the bass, for as long as it has it.
        let (whole, body) = (left_without_bass_at(m, a, wall, at), 1.0 - out_bass(a, at));
        let let_down = m.out_eq.and_then(|e| e.mid).map_or(0.0, |e| 1.0 - power_of(e.db * ((t - e.window.start_ms) as f32 / (e.window.end_ms - e.window.start_ms).max(1) as f32).clamp(0.0, 1.0)));
        let old = x * x * tail.power(at).unwrap_or(0.0) * (whole - let_down * body.min(whole));
        let ducked = m.vocal_duck.filter(|d| t < d.until_ms).map_or(1.0, |d| 1.0 - VOICE_SHARE * (1.0 - 10f64.powf(f64::from(d.db) / 10.0)));
        let new = if t < m.in_delay_ms { 0.0 } else { y * y * head.power(entry).unwrap_or(0.0) * bass_remaining(m, t, x, bass) * ducked };
        (t, loud(old), loud(new))
    }).collect())
}

pub(super) fn power_of(db: f32) -> f64 {
    10f64.powf(f64::from(db) / 10.0)
}

/// The most a quiet opening alone is turned up, dB, and a DJ's share of what is missing and most.
const LIFT_DB: f32 = 5.0;
const DJ_LIFT: (f32, f32) = (0.6, 5.0);
/// What an opening may be under the last song untouched, dB, and the share of the rest made up for.
pub(super) const LIFT_FREE_DB: f32 = 3.0;
const LIFT_SHARE: f32 = 0.6;
/// How far a song's peaks stand over the level of 200 ms of it, dB, and how slowly the gain goes back.
pub(super) const LIFT_CREST_DB: f32 = 11.0;
pub(super) const LIFT_MS_PER_DB: f32 = 1_800.0;
