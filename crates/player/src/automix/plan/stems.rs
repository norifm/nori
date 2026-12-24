//! A mix with the songs taken apart: the old song's singer carries on alone over the new song's beat
//! ([`SingerStays`]), or the new one's comes in alone over the old beat ([`Part::Band`]). One band changes for the other
//! on a bar, under a voice that sings on through it.

use super::super::structure::harmony_fit;
use super::*;
use crate::types::{BarProfile, HeldBack, Part, SingerStays};

/// The old singer alone over the new band, bars: shorter is no line, longer is a remix nobody asked for.
const CARRIED_BARS: (f64, f64) = (2.0, 12.0);
const CARRIED_MS: f64 = 20_000.0;
/// A pause between two lines, bars at most.
const PAUSE_BARS: f64 = 1.5;
/// How much of that is sung.
const CARRIED_SUNG: f64 = 0.6;
/// How much of it the new song may sing: that is held back, and what is left has to be a band.
const CARRIED_OVER: f64 = 0.35;
/// The band goes just before the bar the new one starts on: its last beat is heard, not one more kick.
const BAND_GOES_MS: i64 = 60;
/// How loud a band is over its first bars to sing over, against the outgoing song in as many bars before, dB.
const BAND_DB: f32 = -4.0;
const LANDED_BARS: f64 = 2.0;
/// How long the last word is let go over at least.
const LAST_FADE_MS: i64 = 150;
/// How well the notes of both ends go together at least for one to be sung over the other ([`harmony_fit`]).
const SUNG_OVER_FIT: f64 = 0.15;

/// Whether a singer may be left alone. Not with the network there is: rated by ear, a third of such mixes were bad, the
/// singer muffled (5 to 9 kHz 6 to 27 dB down) or chopped. The planner's tests go on with it.
const SINGERS_ALONE: bool = cfg!(test);

/// `p` with one singer over the other song's band, where the two songs allow it.
pub(super) fn sung_over(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    if !SINGERS_ALONE || s.style != MixStyle::Dj || !holds_singers(s) || !p.kind.beat_matched() || p.out_loop.is_some() || p.roll.is_some() || p.brake.is_some() {
        return None;
    }
    let (mut carried, mut teased) = (p.clone(), p.clone());
    if carry_singer(&mut carried, a, b, room, s).is_ok() { Some(carried) } else { tease_singer(&mut teased, a, b).is_ok().then_some(teased) }
}

/// Whether `p` is one of those already.
pub(super) fn is_sung_over(p: &TransitionPlan) -> bool {
    p.singer_stays.is_some() || p.held_back.is_some_and(|h| h.part == Part::Band)
}

/// Whether the incoming band is there to be sung over from `lands` ms of `p` on: it drums, and is about as loud as the
/// outgoing song was before. Anything less is a hole where a drop should be.
fn band_lands(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, lands: f64) -> bool {
    let bar = bar_ms(b) / p.in_ratio_at(lands);
    let song = |t: f64| p.in_start_ms as f64 + p.in_song_ms(t);
    let bars: Vec<&BarProfile> = b.intro_bars.iter().filter(|x| (song(lands - 0.5 * bar)..song(lands + (LANDED_BARS - 0.5) * bar)).contains(&(x.start_ms as f64))).collect();
    if bars.is_empty() || bars.iter().filter(|x| !moves::beatless(x)).count() * 2 < bars.len() {
        return false;
    }
    let Some((before, after)) = bridge::levels_at(p, a, b, lands as i64, (LANDED_BARS * bar) as i64) else {
        return bars.iter().map(|x| x.level_db).sum::<f32>() / bars.len() as f32 >= BAND_DB;
    };
    after + loudness_gap(a, b) - before >= BAND_DB
}

/// Whether one song can be sung over the other: their notes, `p`'s key shift counted, do not rub.
fn in_tune(p: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let (Some(tail), Some(head)) = (&a.tail, &b.head) else { return true };
    let shift = p.in_key.map_or(0, |k| k.semitones.round() as i32);
    harmony_fit(&tail.harmony, &transposed_notes(&head.harmony, shift)).is_none_or(|fit| fit >= SUNG_OVER_FIT)
}

/// How much of `[from, to)` ms `is` holds in.
fn share_of(is: impl Fn(f64) -> bool, from: f64, to: f64) -> f64 {
    let steps = ((to - from) / 100.0).max(1.0) as usize;
    (0..steps).filter(|&i| is(from + 100.0 * (i as f64 + 0.5))).count() as f64 / steps as f64
}

/// Where the old singer's last line ends, ms into `p`, when it is sung on through the landing.
fn carried_to(p: &TransitionPlan, a: &TrackAnalysis, lands: i64) -> Option<i64> {
    let bar = bar_ms(a);
    let song = |t: f64| p.out_start_ms as f64 + p.out_heard_ms(t);
    let first = lands as f64;
    let sung = |t: f64| moves::lead_at(a, &a.outro_bars, song(t));
    let mut last = p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64);
    // A word or two bars after the last line is no line.
    let steps = ((last - first) / 100.0).max(0.0) as usize;
    let at = |i: usize| first + 100.0 * i as f64;
    let mut line = 0;
    if let Some(end) = (0..steps).find(|&i| {
        if sung(at(i)) {
            line = i + 1;
        }
        (i - line.min(i)) as f64 * 100.0 > PAUSE_BARS * bar
    }) {
        if share_of(sung, at(end), last) * (last - at(end)) < bar {
            last = at(line);
        }
    }
    let bars = (last - first) / bar;
    // Sung on into the first bar of the new band, or nobody carries over.
    ((CARRIED_BARS.0..=CARRIED_BARS.1).contains(&bars) && last - first <= CARRIED_MS && share_of(sung, first, last) >= CARRIED_SUNG && share_of(sung, first, first + bar) >= 0.5).then_some(last as i64)
}

/// How long the new singer is alone before its band drops in, bars.
const TEASED_BARS: (f64, f64) = (2.0, 8.0);
/// How much of that is sung, and how much of it the old one may sing.
const TEASED_SUNG: f64 = 0.6;
const TEASED_OVER: f64 = 0.15;

/// The new singer over the old beat: its line before the landing is heard by itself over the old band, and then its own
/// band drops in under it.
fn tease_singer(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Result<(), String> {
    let swap = p.bass_swap.ok_or("no swap")?;
    if p.in_loop.is_some() {
        return Err("a loop".into());
    }
    let lands = (swap.at_ms + swap.len_ms) as f64;
    let bar = bar_ms(b) / p.in_ratio_at(lands);
    let new = |t: f64| moves::lead_at(b, &b.intro_bars, p.in_start_ms as f64 + p.in_song_ms(t));
    let old = |t: f64| moves::lead_at(a, &a.outro_bars, p.out_start_ms as f64 + p.out_heard_ms(t));
    // The most bars back from the landing that are sung by the new one alone.
    let most = ((lands - p.in_heard_ms() as f64) / bar + 0.1).floor().min(TEASED_BARS.1) as i64;
    let bars = (TEASED_BARS.0 as i64..=most).rev().find(|&n| share_of(new, lands - n as f64 * bar, lands) >= TEASED_SUNG && new(lands - (n as f64 - 0.5) * bar)).ok_or("nobody sings into the landing")?;
    let from = lands - bars as f64 * bar;
    // The old song has sung its last by then.
    let over = a.vocal_end_ms > 0 && p.wall_of_out_heard((a.vocal_end_ms - p.out_start_ms) as f64) > lands + bar;
    if over || share_of(old, from, lands) > TEASED_OVER {
        return Err("both sing".into());
    }
    if !band_lands(p, a, b, lands) {
        return Err("no band there".into());
    }
    if !in_tune(p, a, b) {
        return Err("out of tune".into());
    }
    let lands = lands as i64;
    // In with its first word, at full level: alone it hides nothing.
    let from = (from as i64 - (0.25 * bar) as i64).max(p.in_heard_ms());
    p.held_back = Some(HeldBack { part: Part::Band, from_ms: 0, at_ms: lands, db: -60.0 });
    (p.in_fade_start_ms, p.in_fade_end_ms) = (from, (from + (0.25 * bar) as i64).max(from + 1));
    (p.vocal_duck, p.in_eq, p.highs_in, p.in_low_pass, p.in_high_pass, p.fader_ride, p.mid_dip) = (None, None, None, None, None, None, None);
    p.bass_swap = Some(BassSwap { at_ms: lands - BAND_GOES_MS, len_ms: BAND_GOES_MS, ..swap });
    p.reason += &format!(", its singer first for {bars} bars");
    Ok(())
}

/// The old singer over the new beat: on the landing the old band goes and the new one is there, whole, and the line
/// under way is sung to its end over it. The new singer waits for that.
fn carry_singer(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Result<(), String> {
    let swap = p.bass_swap.ok_or("no swap")?;
    let lands = swap.at_ms + swap.len_ms;
    let bar = bar_ms(a);
    let last = carried_to(p, a, lands).ok_or("no line through the landing")?;
    // Without its singer a verse is no band.
    let new = |t: f64| moves::lead_at(b, &b.intro_bars, p.in_start_ms as f64 + p.in_song_ms(t));
    if share_of(new, lands as f64, last as f64) > CARRIED_OVER {
        return Err("both sing".into());
    }
    if !band_lands(p, a, b, lands as f64) {
        return Err("no band there".into());
    }
    if !in_tune(p, a, b) {
        return Err("out of tune".into());
    }
    // Within the song, the longest mix and the stretch that keeps its tempo; past the song's end the whole mix would be
    // squeezed off its beat.
    let over = p.wall_of_out_heard((a.silence_end_ms - p.out_start_ms) as f64) as i64;
    let end = (last + LAST_WORD_MS + (0.5 * bar) as i64).min(over);
    if end < last + LAST_FADE_MS || end > (room.max_len + p.in_delay_ms).min(slows_at(p, room)) {
        return Err("no room for the line".into());
    }
    if end > p.duration_ms {
        p.lengthen(end);
        if p.in_key.is_some_and(|k| key_returns(p, f64::from(k.semitones), b, room.in_dur, s.style).is_none()) {
            return Err("no way back from the key".into());
        }
    }
    p.singer_stays = Some(SingerStays { at_ms: (lands - BAND_GOES_MS).max(0), len_ms: BAND_GOES_MS });
    (p.out_fade_start_ms, p.out_fade_end_ms, p.out_tail) = ((last + LAST_WORD_MS).min(end - LAST_FADE_MS), end, None);
    // Nothing thins the singer, and the new band comes in whole.
    (p.low_pass, p.out_eq, p.in_eq, p.highs_in, p.fader_ride, p.mid_dip, p.vocal_duck) = (None, None, None, None, None, None, None);
    p.high_pass = p.high_pass.filter(|h| h.end_ms <= lands);
    p.in_fade_end_ms = p.in_fade_end_ms.min(lands);
    p.bass_swap = Some(BassSwap { at_ms: lands - BAND_GOES_MS, len_ms: BAND_GOES_MS, ..swap });
    p.held_back = None;
    bridge::hold_singer(p, a, b);
    p.reason += ", its singer on over the new beat";
    Ok(())
}
