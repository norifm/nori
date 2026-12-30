//! Look inside the bars for a rest spanning the handoff. Only a
//! forecast here. The mixer listens for the actual drop and recovery.

use super::{Room, sings_after, sings_before, vocal_release};
use crate::automix::mixer::{deck_gains, fader_gains, LIFT_RELEASE_MS, LONG_BREAK_DECAY_S, ROOM_TAIL_MS, SOLO_RELEASE_MS, SWAP_HEARD};
use crate::automix::trust;
use crate::types::{AutoMixSettings, BassSwap, DeckEq, Edge, FadeCurve, FaderRide, HighsIn, HeldBack, Opening, Part, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, VocalDuck, Window};

mod lead;
mod verse;
pub(super) use verse::opening_line;
pub(super) use lead::{across_stop, blend_before_stop, lift_first_line};
use lead::count_in;

pub(super) fn protect_pickup(b: &mut TrackAnalysis) {
    lead::protect(b);
}

const STEP: i64 = Edge::LEVEL_MS;

/// Under a long ring-out, a quiet drumless pickup can disappear
/// entirely behind the vocal cut. Cue its first measured phrase
/// if all the words still come after the fade.
pub(super) fn quiet_intro(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let Some(duck) = m.vocal_duck else { return };
    let cue = b.intro_end_ms;
    let end = cue + m.duration_ms;
    let bar = super::bar_ms(b) as i64;
    if m.in_delay_ms != 0 || m.fader_ride.is_some() || m.opening.is_some() || a.vocal_end_ms <= m.out_start_ms
        || m.out_start_ms + duck.until_ms <= a.vocal_end_ms + duck.release_ms
        || m.out_fade_start_ms <= bar || cue < m.in_start_ms + bar || cue > b.silence_start_ms + super::MAX_SKIP_MS
        || cue.abs_diff(b.mixramp_start_ms) > STEP as u64 || end > room.in_dur
        || b.vocals.is_empty() || b.vocal_start_ms < end || !super::moves::no_drums(b, 0.0, end as f64) {
        return;
    }
    m.in_start_ms = cue;
    m.vocal_duck = None;
    let window = Window { start_ms: m.out_fade_start_ms - bar, end_ms: m.duration_ms };
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: 2.0 });
    m.reason += ", the opening phrase under the release";
}

/// A bass pulse alone can read as loud as the whole song. Cue only
/// far enough in to reach its first voice, and only through measured
/// sub-bass. An audible riff, hat or earlier vocal keeps the intro.
pub(super) fn bass_cue(b: &TrackAnalysis, length: i64) -> Option<i64> {
    let first = b.vocal_start_ms;
    let cue = first - length;
    let skip = cue - b.silence_start_ms;
    if skip <= super::MAX_SKIP_MS || skip > b.duration_ms / 4 || skip as f64 > super::CUED_PAST_MS
        || b.silence_start_ms < 0 || b.lufs <= -60.0 || b.vocal_end_ms <= first
        || first >= b.silence_end_ms || (1..first).contains(&b.drop_ms)
        || b.vocals.iter().any(|v| v.start_ms < first) || super::moves::first_lead(b).is_some_and(|t| t < first) {
        return None;
    }
    let h = b.head.as_ref()?;
    let n = h.levels.len();
    if n != Edge::LEVELS || cue > n as i64 * STEP || h.bass_percent.len() != n || h.highs.len() != n || h.mids.len() != n {
        return None;
    }
    let db = |v: u8| -0.5 * f32::from(v) - b.lufs;
    let mut bass_ms = 0;
    for (i, &v) in h.levels.iter().enumerate().take((first / STEP) as usize) {
        if db(h.mids[i]) > -10.0 || db(h.highs[i]) > -24.0 {
            return None;
        }
        if db(v) > -10.0 {
            if !(95..=100).contains(&h.bass_percent[i]) { return None; }
            if (b.silence_start_ms..cue).contains(&(i as i64 * STEP)) {
                bass_ms += STEP;
            }
        }
    }
    (bass_ms >= super::MAX_SKIP_MS && 2 * bass_ms >= skip).then_some(cue)
}

/// Keep the outgoing beat at its own speed. The new lows take over
/// during the last phrase. A sung ending gets a little space, less
/// when a shout runs right up to the stop.
pub(super) fn over_bass(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
    use crate::types::{MixStyle, Sweep};
    if s.style != MixStyle::Dj || !s.filter_effects || !s.bass_swap || s.previous == Some(TransitionKind::FilterRide)
        || room.max_len < 12_000 || b.vocal_start_ms >= room.in_dur {
        return None;
    }
    let cue = bass_cue(b, room.max_len)?;
    let ending = super::Ending::of(a, room.out_dur);
    let last = super::held_word(a).unwrap_or(a.vocal_end_ms);
    let end = ending.stop.filter(|&t| ending.skipped(t) <= super::MAX_SKIP_MS as f64 && t >= last as f64)
        .unwrap_or(ending.music_end) as i64;
    let bar = (super::bar_ms(a) as i64).clamp(1500, 2500);
    let sung = last > end - 3 * bar;
    let space = if !sung { 0 } else if end - last < bar { bar / 2 } else { bar };
    let hand = room.max_len - space;
    let start = end - hand;
    if start < a.silence_start_ms.max(0) || end > room.out_dur || end < last || cue - b.silence_start_ms > room.in_dur / 4 {
        return None;
    }
    // A detected line can run right up to a cold stop. Keep the
    // longer fade unless the voice is still there at its release.
    let release = vocal_release(a).min(end);
    let singing = |t: i64| super::moves::sings_over(a, a.tail.as_ref(), true, (t - STEP) as f64, super::moves::LEAD_UNDER_DB) == Some(true);
    let fade = if sung && singing(end) {
        end - bar / 4
    } else if release > last && singing(release) {
        release - bar / 4
    } else {
        last - bar / 2
    };
    let mut p = super::blank(TransitionKind::FilterRide, start, cue, room.max_len, "carrying the beat over a bass intro".into());
    p.in_gain_db = super::loudness_trim(Some(a), Some(b), s);
    p.fade_curve = FadeCurve::SineSquared;
    p.in_fade_end_ms = (5 * bar).min(hand - 2 * bar);
    p.out_fade_start_ms = (fade - start).clamp(hand - 3 * bar, hand - super::MIN_FADE_MS);
    p.out_fade_end_ms = hand;
    let at_ms = hand - bar - if sung { bar } else { super::MIN_FADE_MS };
    p.bass_swap = Some(BassSwap { at_ms, len_ms: bar, cut_hz: super::BASS_CUT_HZ });
    p.in_high_pass = Some(Sweep { start_ms: hand - 3 * bar, end_ms: hand, from_hz: super::BASS_CUT_HZ, to_hz: 26.0 });
    p.high_pass = Some(Sweep { start_ms: p.out_fade_start_ms.max(hand - 2 * bar), end_ms: hand, from_hz: 24.0, to_hz: 1090.0 });
    p.takeover_ms = Some(hand);
    bass_release(&mut p, a, last, bar, ending.music_end as i64);
    if !sung {
        bass_pickup(&mut p, a, b, bar, room);
    }
    super::soften(&mut p);
    Some(p)
}

/// If the last bar is still playing at a cold stop, a three-bar fade
/// into sub-bass alone sounds like the song ended early. Let B answer
/// just inside the last two beats. Only borrow from verified bass.
fn bass_pickup(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, bar: i64, room: Room) {
    use crate::types::{Sweep, Tail};
    use super::ear::{BAND, BASS, DRUMS};

    let end = p.duration_ms;
    let stop = p.out_start_ms + end;
    if stop != a.stop_ms || end != p.out_fade_end_ms || p.out_fade_start_ms != end - 3 * bar
        || !super::has_pulse(a, stop - 3 * bar, stop)
        || a.vocals.iter().any(|v| v.end_ms > stop - 3 * bar) || !(-55.0..0.0).contains(&a.lufs) {
        return;
    }
    let (Some(t), Some(swap), Some(open), Some(cut)) =
        (&a.tail, &mut p.bass_swap, &mut p.in_high_pass, &mut p.high_pass) else { return };
    let origin = (a.duration_ms - Edge::LEVELS as i64 * STEP).max(0);
    let n = (stop - origin + STEP - 1).div_euclid(STEP);
    let count = bar / STEP;
    if n < 3 * count || n > Edge::LEVELS as i64 || t.levels.len() != Edge::LEVELS || t.highs.len() != Edge::LEVELS
        || t.parts.len() != 4 * Edge::LEVELS || t.bass_percent.len() != Edge::LEVELS {
        return;
    }
    let power = |part: &[u8]| part[(n - count) as usize..n as usize].iter().map(|&v| super::edge_power(v)).sum::<f64>();
    let total = power(&t.levels);
    if super::super::loudness::db(total / count as f64) < f64::from(a.lufs) - 9.0 {
        return;
    }
    let beat = bar / super::bar_beats(a);
    let advance = (3 * beat / 2).min(bar / 2).min(Edge::LEVELS as i64 * STEP - p.in_start_ms);
    if advance < beat / 2 { return; }
    let Some(cue) = bass_cue(b, end - advance) else { return };
    if cue - b.silence_start_ms > room.in_dur / 4 {
        return;
    }
    p.in_start_ms = cue;
    p.takeover_ms = Some(end - advance);
    (open.start_ms, open.end_ms) = (end - 2 * bar, end - beat);
    // Keep an exposed pulse right through the pickup. A single
    // loud fill underneath a riff isn't a bass-led ending. Listen
    // over the original fade as well as to the last bar.
    let lows = &t.bass_percent[(n - 3 * count) as usize..n as usize];
    let bass: i64 = lows.iter().filter(|&&v| v <= 100).map(|&v| i64::from(v)).sum();
    let pulse = power(t.part(DRUMS)) + power(t.part(BASS));
    let tune = power(t.part(BAND)) + power(&t.highs);
    if bass >= 60 * lows.len() as i64 && pulse > 2.0 * tune {
        p.out_fade_start_ms = end - bar - 2 * beat;
        p.out_fade_end_ms = end - beat;
        p.out_tail = Some(Tail { db: -5.0, end_ms: end });
        (swap.at_ms, swap.len_ms) = (end - 3 * beat / 2, 3 * beat / 2);
        cut.to_hz = 135.0;
    } else {
        p.out_fade_start_ms = end - bar;
        p.low_pass = Some(Sweep { start_ms: end - 2 * bar, end_ms: end, from_hz: 18_000.0, to_hz: 1700.0 });
        (swap.at_ms, swap.len_ms) = (end - 2 * beat, beat);
        cut.to_hz = 240.0;
    }
    cut.start_ms = p.out_fade_start_ms;
    p.reason += ", answering over the last beats";
}

/// Move the whole bass intro, keeping its cue and first word fixed on B.
/// Only a sustained rest can replace time that would have played on A.
fn bass_release(p: &mut TransitionPlan, a: &TrackAnalysis, last: i64, bar: i64, music_end: i64) {
    let (Some(tail), Some(swap), Some(open), Some(cut)) =
        (&a.tail, &mut p.bass_swap, &mut p.in_high_pass, &mut p.high_pass) else { return };
    let voice = tail.part(super::ear::VOICE);
    if tail.levels.len() != Edge::LEVELS || voice.len() != Edge::LEVELS || !(-55.0..0.0).contains(&a.lufs) {
        return;
    }
    let stop = p.out_start_ms + p.out_fade_end_ms;
    let space = p.duration_ms - p.out_fade_end_ms;
    let origin = (a.duration_ms - Edge::LEVELS as i64 * STEP).max(0);
    let n = ((stop - origin + STEP - 1) / STEP) as usize;
    let Some(levels) = tail.levels.get(..n) else { return };
    let db = |v: u8| -0.5 * f32::from(v) - a.lufs;
    let Some(i) = levels.iter().rposition(|&v| db(v) >= -10.0) else { return };
    let loud = (origin + (i + 1) as i64 * STEP).min(stop);
    let last = a.vocals.iter().fold(last, |t, v| t.max(v.end_ms));
    let gap = stop - loud;
    let beat = bar / super::bar_beats(a);
    // Let the last note ring over the incoming lows. Answer on
    // a whole beat about two seconds later, before the pause drags.
    let ring = ((2_000 + beat / 2) / beat) * beat;
    let answer = gap >= 4_000.max(2 * bar);
    let advance = if answer {
        // A single release from near full level to a quiet floor in
        // about a second. Even one later return keeps the original fade.
        let Some(full) = levels[..=i].iter().rposition(|&v| db(v) >= -5.0) else { return };
        if loud < last || i - full > 2
            || levels[full..=i + 4].windows(2).any(|w| w[1] < w[0])
            || levels[i + 4..].iter().any(|&v| db(v) >= -20.0)
            || voice[i + 1..n].iter().any(|&v| db(v) >= -12.0) {
            return;
        }
        (gap + space - ring).min(4 * bar).min(7_500)
    } else {
        // A sung line, a full second of rest, then an instrumental
        // swell right to the stop. Borrow only from the space after it.
        if last <= 0 || stop - last < bar || space == 0 || i + 1 != n || db(levels[i]) < -5.0
            || tail.bass_percent.len() != Edge::LEVELS {
            return;
        }
        let Some(rest) = levels.iter().rposition(|&v| db(v) < -20.0) else { return };
        // The four-bar handoff starts with a bar-long bass swap.
        // A must have yielded its lows by the middle of that swap.
        let exchange = n.saturating_sub(((4 * bar - bar / 2) / STEP) as usize);
        if rest < 4 || i - rest < 6 || db(levels[i - 4]) >= -10.0 || origin + (rest - 4) as i64 * STEP < last
            || levels[rest - 4..=rest].iter().any(|&v| db(v) >= -20.0)
            || levels[rest..].windows(2).any(|w| !(-2.0..=6.0).contains(&(db(w[1]) - db(w[0]))))
            || voice[rest - 4..n].iter().any(|&v| db(v) >= -15.0)
            || tail.bass_percent[exchange..n].iter().any(|&v| v >= 15) {
            return;
        }
        (bar / 2).min(space - STEP)
    };
    // Whole 20 ms steps are exact sample counts at both 44.1 and 48 kHz.
    let shift = advance / 20 * 20;
    let start = p.out_start_ms - shift;
    let hand = (p.out_fade_end_ms + shift).min(p.duration_ms);
    let release = start + hand;
    let fade = if answer { loud } else { (release - 600).max(last).max(p.out_start_ms + p.out_fade_start_ms) };
    let len = if answer { beat } else { bar };
    let at = if answer { loud - start - len / 2 } else { hand - 4 * bar };
    if shift <= 0 || start < a.silence_start_ms.max(0) || release < music_end - super::MAX_SKIP_MS
        || (answer && release - loud > ring + STEP) || release - fade < super::MIN_FADE_MS
        || at - 2 * bar < p.in_fade_end_ms || at + len > hand {
        return;
    }
    p.out_start_ms = start;
    p.out_fade_start_ms = fade - start;
    p.out_fade_end_ms = hand;
    p.takeover_ms = Some(hand);
    (swap.at_ms, swap.len_ms) = (at, len);
    (open.start_ms, open.end_ms) = (at - 2 * bar, at);
    (cut.start_ms, cut.end_ms, cut.to_hz) = (fade - start, hand, 95.0);
}

pub(super) struct Levels<'a> {
    start: i64,
    data: &'a [u8],
}

impl<'a> Levels<'a> {
    pub(super) fn intro(b: &'a TrackAnalysis) -> Option<Self> {
        Some(Self::starting(&b.head.as_ref()?.levels))
    }

    pub(super) fn starting(data: &'a [u8]) -> Self {
        Self { start: 0, data }
    }

    pub(super) fn outro(a: &'a TrackAnalysis) -> Option<Self> {
        Some(Self::ending(a, &a.tail.as_ref()?.levels))
    }

    pub(super) fn ending(a: &TrackAnalysis, data: &'a [u8]) -> Self {
        Self { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data }
    }

    pub(super) fn power(&self, ms: i64) -> Option<f64> {
        let i = usize::try_from((ms - self.start).div_euclid(STEP)).ok()?;
        Some(super::edge_power(*self.data.get(i)?))
    }

    pub(super) fn db(&self, ms: i64, blocks: i64) -> Option<f32> {
        let mut sum = 0.0;
        for i in 0..blocks {
            sum += self.power(ms + i * STEP + STEP / 2)?;
        }
        Some((10.0 * (sum / blocks as f64).log10()) as f32)
    }
}

pub(super) struct HitLevels {
    /// Last second of the old song, dB relative to its usual level.
    pub ending: f32,
    /// Before and after the new hit, dB relative to that last second.
    pub pickup: f32,
    pub attack: f32,
}

/// One second on each side keeps a lone kick from standing in for a
/// whole riff. Compare the decks after loudness matching.
pub(super) fn hit_levels(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, hit: i64) -> Option<HitLevels> {
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let last = tail.db(at - 1_000, 5)?;
    let matched = last - super::loudness_gap(a, b);
    Some(HitLevels {
        ending: last - a.lufs,
        pickup: head.db(hit - hit.rem_euclid(STEP) - 1_000, 5)? - matched,
        attack: head.db(hit, 5)? - matched,
    })
}

/// The title changes once. Pick the split that puts the most of each
/// deck's audible lead on its own side, not the first isolated hit.
/// Both faders can be fully open for bars while only one song leads.
pub(super) fn takeover(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels::intro(b)?;
    let mut at = m.in_heard_ms();
    let end = m.out_heard_until_ms().round() as i64;
    if end - at < 5 * STEP {
        return None;
    }
    // The recordings are leveled either by ReplayGain or by the mixer.
    // Model that difference once, whichever path applies the gain.
    let gains = fader_gains(m, m.out_gain_db, super::loudness_gap(a, b));
    let (mut best, mut peak, mut sum, mut evidence) = (at, 0.0, 0.0, 0.0);
    while at < end {
        let next = (at + STEP).min(end);
        let ms = (at + next) / 2;
        let t = ms as f64;
        let (x, y) = gains(t);
        let mut out = x * x * tail.power(m.out_start_ms + m.out_heard_ms(t) as i64)?;
        let entry = m.in_start_ms + m.in_sample_ms(t) as i64;
        let mut inc = y * y * head.power(entry)?;
        // A held band leaves the rest of the deck audible. Estimate up
        // to 6 dB of attenuation, following the swap and duck releases.
        let held = |amount: f64| (1.0 - 0.5 * amount).powi(2);
        let mut low_cut = 0.0;
        if let Some(s) = m.bass_swap {
            let swapped = ((ms - s.at_ms) as f64 / s.len_ms.max(1) as f64).clamp(0.0, 1.0);
            out *= held(swapped * (y / SWAP_HEARD).min(1.0));
            low_cut = (1.0 - swapped) * (x / SWAP_HEARD).min(1.0);
        }
        if m.held_back.is_some_and(|d| d.part == Part::Drums && ms < d.at_ms) {
            inc *= held(low_cut) * held(1.0);
        } else {
            // The new bass can already lead while the vocal band is still
            // down. The duck doesn't touch the lows.
            let bass = bass_fraction(b, entry).unwrap_or(0.5);
            let duck = m.vocal_duck.map_or(0.0, |d| ((d.until_ms - ms) as f64 / d.release_ms.max(1) as f64).clamp(0.0, 1.0));
            inc *= bass * (1.0 - low_cut).powi(2) + (1.0 - bass) * held(duck);
        }
        // Relative power limits a loud hit to one vote. Quiet gaps
        // carry little weight, and missing measurements use the faders.
        let lead = (out - inc) / (out + inc + 1e-4) * (next - at) as f64;
        evidence += lead.abs();
        sum += lead;
        if sum > peak {
            (best, peak) = (next, sum);
        }
        at = next;
    }
    (evidence > 1.5 * STEP as f64).then_some(best)
}

/// How far the band comes up out of a quiet pickup at a section
/// marker. Require two seconds of music after it so an isolated
/// accent doesn't cause the outgoing deck to close early.
pub(super) fn pickup_rise(b: &TrackAnalysis, music: i64, at: i64) -> Option<f32> {
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let before = head.db(music, 5)?.max(head.db(at - 2400, 10)?);
    let after = head.db(at, 5)?.min(head.db(at + 1000, 5)?);
    Some(after - before)
}

/// Time from the incoming cue to a sustained entrance after a quiet pickup.
fn pickup_attack(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let exit = m.out_start_ms + m.out_fade_start_ms;
    let start = m.in_start_ms;
    let (last, quiet) = (tail.db(exit - 2000, 9)?, head.db(start, 8)?);
    if quiet + m.in_gain_db > last - 8.0 {
        return None;
    }
    // Ignore a lone hit and a rise from silence to tape noise.
    (2400..=10_000).step_by(STEP as usize).find(|&dt| {
        let t = start + dt;
        head.db(t, 1).is_some_and(|db| db >= quiet + 8.0 && db >= b.lufs - 12.0)
            && pickup_rise(b, start, t).is_some_and(|db| db >= 8.0)
    })
}

/// If the band would arrive after the other deck has gone, start its
/// instrumental pickup earlier so the first hit finds the filters open.
pub(super) fn lead_melt(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let Some(at) = pickup_attack(m, a, b) else { return };
    if at <= m.out_fade_end_ms {
        return;
    }
    let lead = (at - m.in_fade_end_ms).min(room.max_len - m.duration_ms).min(m.out_start_ms - a.silence_start_ms);
    // The jump in level can be the first syllable itself.
    let end = m.in_start_ms + m.duration_ms + lead;
    if lead <= 0 || end > room.in_dur || sings_before(b, end as f64) {
        return;
    }
    preroll(m, lead);
    m.in_delay_ms = 0;
    m.in_fade_start_ms = 0;
    if let Some(hp) = &mut m.in_high_pass {
        hp.start_ms = 0;
    }
}

/// A stop or a wash can run out of sound long before a quiet intro builds.
/// Start the pickup under the last phrase, leaving the first strong entrance
/// just past the exit. Keep the outgoing fade and its reverb on the same hit.
pub(super) fn lead_pickup(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    let stop = m.kind == TransitionKind::MixRampFade && m.out_fade_start_ms == 0
        && (m.out_start_ms == a.stop_ms || m.out_start_ms == a.exit_ms) && m.bass_swap.is_none();
    if !stop && m.kind != TransitionKind::ReverbWash {
        return;
    }
    let Some(at) = pickup_attack(m, a, b) else { return };
    let exit = m.out_start_ms + m.out_fade_start_ms;
    let start = m.in_start_ms;
    // The last measured vowel can be the start of a held word. Give
    // the outgoing line the same margin it gets on a plain fade.
    let mut lead = at - 600;
    if b.vocal_end_ms > 0 {
        lead = lead.min(b.vocal_start_ms - start - (vocal_release(a) - exit).max(0) - 600);
    }
    // The incoming fade will finish at the exit. Once the other deck
    // and its reverb are gone, that part of the mix can be spent up front.
    let keep = m.reverb.map_or(m.duration_ms, |r| super::moves::ring_end(r).max(m.out_fade_end_ms).min(m.duration_ms));
    let spare = (room.max_len - keep).min(m.out_start_ms - a.silence_start_ms).max(0);
    lead = lead.min(m.out_fade_start_ms + spare);
    if lead < 1200 || lead <= m.out_fade_start_ms - m.in_delay_ms || m.duration_ms - m.out_fade_start_ms + lead > room.in_dur - start {
        return;
    }
    if lead > m.out_fade_start_ms {
        preroll(m, lead - m.out_fade_start_ms);
        m.duration_ms = m.duration_ms.min(room.max_len);
    }
    m.in_delay_ms = m.out_fade_start_ms - lead;
    m.in_fade_start_ms = m.in_delay_ms;
    m.in_fade_end_ms = m.out_fade_start_ms;
    m.reason += ", quiet pickup under the last phrase";
}

/// Pitch tracking can end on the attack of the final sung note. If
/// it rose from a quiet accompaniment, wait for the level to fall
/// again before letting the next singer in. A steady beat or a single
/// transient is not enough evidence to move the handoff.
pub(super) fn held_note(a: &TrackAnalysis) -> Option<i64> {
    let at = a.vocal_end_ms;
    if at <= 0 || !a.vocals.is_empty() {
        return None;
    }
    let tail = Levels::outro(a)?;
    let bed = tail.db(at - 1400, 5)?;
    let note = tail.db(at - STEP, 2)?;
    if note < bed + 7.0 || tail.db(at + STEP, 2)? < bed + 5.0 {
        return None;
    }
    (600..=1800).step_by(STEP as usize).map(|t| at + t).find(|&t| {
        t < a.silence_end_ms && tail.db(t, 2).is_some_and(|db| db <= bed + 3.0)
    })
}

/// Don't repeat an empty beat at the end of a steep fade.
pub(super) fn faded_beat(a: &TrackAnalysis, at: i64) -> bool {
    let Some(tail) = Levels::outro(a) else { return false };
    let Some(beat) = tail.db(at, 2) else { return false };
    beat < -24.0 && tail.db(at - 1400, 5).is_some_and(|db| db > beat + 10.0)
}

/// A short lock at the end of a long fade may have no audible beat
/// left to trade. Give a much louder entrance a longer blend instead.
pub(super) fn spent_lock(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    if m.duration_ms >= 4500 || m.in_loop.is_some() || m.out_loop.is_some() {
        return false;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return false };
    let head = Levels { start: 0, data: &edge.levels };
    let at = m.out_start_ms;
    tail.db(at - 1000, 5).is_some_and(|db| db < -38.0
        && tail.db(at, 5).is_some_and(|next| next < db - 3.0)
        && head.db(m.in_start_ms, 5).is_some_and(|first| first > db + 22.0))
}

/// A solo tempo glide should still have a band to land on.
pub(super) fn fades_away(a: &TrackAnalysis, start: i64, end: i64) -> bool {
    let Some(tail) = Levels::outro(a) else { return false };
    tail.db(start, 5).zip(tail.db(end - 1000, 5)).is_some_and(|(x, y)| x - y > 9.0)
}

/// A beatless opening can land between two widely spaced notes. Start
/// on the previous note so the room has a chord to carry through the rest.
pub(super) fn last_note(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, music: i64) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let quiet = tail.db(at, 3)?.max(head.db(music, 3)?);
    let note = (1..=12).map(|i| at - STEP * i)
        .find(|&t| tail.db(t, 2).is_some_and(|db| db > quiet + 12.0))?;
    let start = note - 2 * STEP;
    (start >= a.silence_start_ms && !sings_after(a, start as f64)).then_some(start)
}

/// A short wash that starts in the dying resonance can miss the chord
/// entirely. Catch it before the drop, keeping the stop on the same beat.
pub(super) fn stop_preroll(a: &TrackAnalysis, b: &TrackAnalysis, at: i64, entry: i64) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let quiet = tail.db(at - 1000, 5)?;
    let faded = tail.db(at - 2000, 5)? >= quiet + 9.0 && tail.db(at, 2)? <= quiet + 6.0;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let early = head.db(entry, 6)?;
    let lead = if faded && early > quiet + 4.0 {
        2400
    } else if early < quiet - 11.0 && !sings_before(b, (entry + 2400) as f64) {
        1200
    } else {
        return None;
    };
    (at - lead >= a.silence_start_ms).then_some(lead)
}

/// Follow both clocks through loops and tempo changes. Two quiet
/// blocks in a row leave room for a return. A single offbeat does not.
fn has_rest(m: &TransitionPlan, tail: &Levels, head: &Levels, db: f32) -> bool {
    let gains = deck_gains(m);
    let target = 10f64.powf((db as f64 - 3.0) / 10.0);
    let mut previous = false;
    for ms in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let (x, y) = gains(t);
        let out = tail.power(m.out_start_ms + m.out_heard_ms(t) as i64).unwrap_or_default();
        let inc = head.power(m.in_start_ms + m.in_sample_ms(t) as i64).unwrap_or_default();
        let quiet = x * x * out + y * y * inc < target * (x * x + y * y).max(1.0);
        if quiet && previous {
            return true;
        }
        previous = quiet;
    }
    false
}

/// A short equal-power rise can expose a full drum kit all at once
/// after a solo instrument dies away. Ease the first attack in without
/// shifting either cue, or fading across a word or a tempo lock.
fn ease_entry(m: &mut TransitionPlan, tail: &Levels, head: &Levels, a: &TrackAnalysis, b: &TrackAnalysis) {
    if !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || m.in_fade_start_ms != m.in_delay_ms || m.in_fade_end_ms <= m.in_fade_start_ms
        || (sings_after(a, m.out_start_ms as f64) && !a.vocals.is_empty()) {
        return;
    }
    let at = m.out_start_ms + m.in_delay_ms;
    let (Some(last), Some(first)) = (tail.db(at - 600, 3), head.db(m.in_start_ms, 5)) else { return };
    // Whole-track matching may ask for a boost just as the old
    // recording fades into silence. Check the actual pickup first.
    let rise = first - last;
    let quiet = m.kind == TransitionKind::MixRampFade && last < -30.0 && b.vocals.is_empty()
        && m.in_gain_db > -6.0 && rise + m.in_gain_db > 12.0
        && m.in_fade_end_ms - m.in_delay_ms <= 600;
    if !quiet && sings_after(a, m.out_start_ms as f64) {
        return;
    }
    if quiet {
        m.in_gain_db = m.in_gain_db.min(0.0);
        let span = ((rise - 3.0) * 170.0).clamp(1500.0, 3600.0) as i64;
        m.in_fade_end_ms = (m.in_delay_ms + span).min(m.duration_ms);
        m.fade_curve = FadeCurve::SineSquared;
        return;
    }
    if rise < 20.0 {
        return;
    }
    // Leave at most 6 dB for the initial attack. Give the rest of the
    // rise about 100 ms per dB, up to 3.2 s.
    let span = ((rise - 6.0) * 100.0).min(3200.0) as i64;
    let open = m.in_fade_end_ms.max((m.in_delay_ms + span).min(m.duration_ms));
    if !sings_before(b, (m.in_start_ms + open - m.in_delay_ms) as f64) {
        // A final note coming out of near silence can start the
        // rise by itself. Wait for it before opening the other deck.
        if last < -40.0 && rise > 24.0 && open - m.in_delay_ms >= 5000 && tail.db(at + 1200, 5).is_some_and(|x| x > last + 6.0) {
            m.in_delay_ms += 1400;
            m.in_fade_start_ms += 1400;
        }
        m.in_fade_end_ms = open;
        m.fade_curve = FadeCurve::SineSquared;
    }
}

/// A short sweep can expose the whole band at once. Estimate the
/// steepest rise across the entrance, allowing for both deck clocks.
fn ease_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, before: f32, b: &TrackAnalysis) -> Option<FaderRide> {
    let heard = m.in_heard_ms();
    let sweep = m.in_high_pass.filter(|hp| hp.end_ms - hp.start_ms <= 2400);
    let from = sweep.map_or(heard, |hp| heard.max(hp.end_ms - 600));
    if from + 1200 > m.duration_ms {
        return None;
    }
    let gains = deck_gains(m);
    // Five blocks per second. Keep the two decks separate so a final
    // accent on the outgoing track cannot turn down the new one.
    let mut outgoing = [0.0; 30];
    let mut power = [0.0; 30];
    for (i, sample) in power.iter_mut().enumerate() {
        let t = from + (i as i64 - 5) * STEP + STEP / 2;
        let wall = t.max(0) as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + if t < 0 { t } else { m.out_heard_ms(wall) as i64 };
        outgoing[i] = x * x * tail.power(out).unwrap_or_default();
        *sample = outgoing[i];
        if t >= heard {
            let at = m.in_start_ms + m.in_sample_ms(wall) as i64;
            let filtered = sweep.is_some_and(|s| t < s.end_ms - (s.end_ms - s.start_ms) / 3);
            *sample += y * y * head.power(at)? * if filtered { 0.06 } else { 1.0 };
        }
    }
    let floor = 5.0 * 10f64.powf((before as f64 - 6.0) / 10.0);
    let rise = |w: &[f64]| w[5..].iter().sum::<f64>() / w[..5].iter().sum::<f64>().max(floor);
    let (i, ratio) = power.windows(10).take(11).map(rise).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
    if ratio < 8.0 || rise(&outgoing[i..i + 10]) > 4.0 {
        return None;
    }
    let at = from + (i as i64 + 2) * STEP;
    // A long beat-matched build already rides the fader. Releasing
    // another cut while it is still opening steepens the same rise.
    if m.kind.beat_matched() && m.in_fade_end_ms > at + 1200 {
        return None;
    }
    let room = m.duration_ms - at;
    if room < 950 {
        return None;
    }
    // An echo ducks under the next hit, leaving the full attack
    // exposed. Release at no more than 5 dB per second.
    let attack = match m.kind {
        TransitionKind::MixRampFade if before < -32.0 && ratio > 32.0 => 1.0,
        TransitionKind::MixRampFade => 3.0,
        TransitionKind::EchoOut => 0.0,
        _ => 2.0,
    };
    let hold = if m.kind == TransitionKind::EchoOut && ratio > 10.0 { 600 } else { 0 };
    let mut depth = (10.0 * ratio.log10() - attack).min(if before < -32.0 { 16.0 } else { 12.0 }).min(room as f64 / 200.0);
    let end_ms = at + room.min((depth * 300.0) as i64) + hold;
    if sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end_ms as f64)) {
        // When the outgoing fader is already closing on a quiet
        // chord, a loud first word has more room to come down.
        let solo = matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade) && before < -25.0 && m.out_fade_start_ms <= at + 300;
        depth = depth.min(if solo && ratio > 100.0 && before < -32.0 { 10.0 } else if solo { 7.5 } else { 5.5 });
    }
    // If the band is already building, releasing a cut at the same
    // time can exaggerate the next accent.
    if power[i + 5..].windows(10).any(|w| rise(w) > 3.2) {
        return None;
    }
    Some(FaderRide { approach: None, outgoing: false, window: Window { start_ms: at + hold, end_ms }, db: -depth as f32 })
}

/// Leave some power for the upper harmonics even if the opening is
/// all bass. Older analyses use the original 75% estimate.
fn bass_share(m: &TransitionPlan, b: &TrackAnalysis) -> f64 {
    let Some(swap) = m.bass_swap.filter(|s| s.len_ms <= 2000) else { return 0.75 };
    let at = m.in_start_ms + m.in_song_ms((swap.at_ms + swap.len_ms / 2) as f64) as i64;
    bass_fraction(b, at).unwrap_or(0.75)
}

fn bass_fraction(b: &TrackAnalysis, ms: i64) -> Option<f64> {
    let &pct = b.head.as_ref()?.bass_percent.get((ms / STEP) as usize)?;
    (pct <= 100).then(|| (f64::from(pct) / 100.0).min(0.94))
}

/// The share of the outgoing song's power at `t` ms into `m` that is left once its bass has gone over; 1 without a swap
/// or a measured ending.
fn left_without_bass(m: &TransitionPlan, a: &TrackAnalysis, t: f64) -> f64 {
    left_without_bass_at(m, a, t, m.out_start_ms + m.out_heard_ms(t) as i64)
}

/// [`left_without_bass`] where the outgoing song is heard `at` ms of it.
fn left_without_bass_at(m: &TransitionPlan, a: &TrackAnalysis, t: f64, at: i64) -> f64 {
    let Some((swap, tail)) = m.bass_swap.zip(a.tail.as_ref()) else { return 1.0 };
    let from = (a.duration_ms - tail.levels.len() as i64 * STEP).max(0);
    let at = (at - from).div_euclid(STEP);
    let Some(&pct) = usize::try_from(at).ok().and_then(|i| tail.bass_percent.get(i)) else { return 1.0 };
    let gone = ((t - swap.at_ms as f64) / swap.len_ms.max(1) as f64).clamp(0.0, 1.0);
    1.0 - gone * if pct <= 100 { f64::from(pct) / 100.0 } else { 0.0 }
}

/// The bass's share of the outgoing song's power at `ms` of it; a third unmeasured.
fn out_bass(a: &TrackAnalysis, ms: i64) -> f64 {
    let Some(tail) = a.tail.as_ref() else { return 1.0 / 3.0 };
    let at = (ms - (a.duration_ms - tail.levels.len() as i64 * STEP).max(0)).div_euclid(STEP);
    match usize::try_from(at).ok().and_then(|i| tail.bass_percent.get(i)) {
        Some(&pct) if pct <= 100 => f64::from(pct) / 100.0,
        _ => 1.0 / 3.0,
    }
}

fn bass_remaining(m: &TransitionPlan, t: i64, outgoing: f64, share: f64) -> f64 {
    let Some(swap) = m.bass_swap else { return 1.0 };
    let open = ((t - swap.at_ms) as f64 / swap.len_ms.max(1) as f64).clamp(0.0, 1.0);
    // The outgoing fader relinquishes the bass as it closes.
    1.0 - share * (1.0 - open) * (outgoing / SWAP_HEARD).min(1.0)
}

/// A drum entrance can be several bars into an otherwise quiet pickup.
/// Compare a second on either side, with the current faders and the
/// incoming high-pass. Only ride a rise carried by the incoming song.
fn late_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, before: f32, bass_share: f64) -> Option<(i64, f64)> {
    let gains = deck_gains(m);
    // Ten 200 ms blocks span the seconds before and after each hit.
    let mut power = [[0.0; 2]; 10];
    let mut best = None;
    let mut peak = 4.5;
    // A pickup already open at a stop can leave a short breath before
    // the first hit. Compare that hit to the previous phrase too, so a
    // return to the same level doesn't turn into a second fade-in.
    let pickup = matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        && m.in_fade_end_ms <= m.out_fade_start_ms && m.in_fade_end_ms - m.in_heard_ms() >= 1200;
    let margin = if pickup { 3.0 } else { 14.0 };
    let floor = 5.0 * 10f64.powf((before as f64 - margin) / 10.0);
    for t in (STEP / 2..m.duration_ms + 1000).step_by(STEP as usize) {
        let wall = t as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + m.out_heard_ms(wall) as i64;
        let inc = m.in_start_ms + m.in_sample_ms(wall) as i64;
        // Approximate the power left during a sweep or a fast bass
        // handover. Combining both losses would count the lows twice.
        let filter = m.in_high_pass.map_or(1.0, |hp| {
            let span = (hp.end_ms - hp.start_ms).max(1);
            let open = ((t - hp.start_ms) as f64 / span as f64).clamp(0.0, 1.0);
            0.04 + 0.96 * open.powi(3)
        });
        let bass = if m.bass_swap.is_some_and(|s| s.len_ms <= 2000) { bass_remaining(m, t, x, bass_share) } else { 1.0 };
        let Some(level) = head.power(inc) else { break };
        power.rotate_left(1);
        power[9] = [x * x * tail.power(out).unwrap_or_default(), y * y * filter.min(bass) * level];
        let at = t + STEP / 2 - 1000;
        let early = at < m.in_fade_end_ms - 1500;
        if at < m.in_heard_ms().max(1000) || at >= m.duration_ms || (early && (m.kind != TransitionKind::FilterRide || m.in_high_pass.is_some())) {
            continue;
        }
        let prior = power[..5].iter().map(|p| p[0] + p[1]).sum::<f64>().max(floor);
        let incoming = power[5..].iter().map(|p| p[1]).sum::<f64>();
        let outgoing = power[5..].iter().map(|p| p[0]).sum::<f64>();
        let ratio = incoming / prior;
        if ratio > peak && incoming > 2.0 * outgoing && (!early || ratio > 7.0) {
            best = Some((at, ratio));
            peak = ratio;
        }
    }
    best
}

/// Keep the pickup at its natural level. Approach the cut before
/// the hit, hold it through the attack, then ease back to unity.
/// A tempo lock keeps its duration even when the gain outlasts it.
fn settle(m: &mut TransitionPlan, head: &Levels, tail: &Levels, before: f32, b: &TrackAnalysis, room: Room, fixed: bool) {
    if m.in_loop.is_some() || m.out_loop.is_some() || (m.fader_ride.is_some() && m.highs_in.is_none()) {
        return;
    }
    if !fixed && m.fader_ride.is_none() {
        if let Some(ride) = lead::accent(m, head, b, room) {
            m.fader_ride = Some(ride);
            return;
        }
    }
    let bass = bass_share(m, b);
    let Some((at, ratio)) = late_rise(m, head, tail, before, bass) else { return };
    if m.fader_ride.is_some_and(|g| at < g.window.end_ms + 1000) {
        return;
    }
    let onset = m.in_start_ms + m.in_song_ms(at as f64) as i64;
    let Some(hit) = head.db(onset, 4) else { return };
    if head.db(onset + 1000, 5).is_some_and(|db| db > hit + 5.0) {
        return;
    }
    // Keep the pickup and the first word clear over a fading chord
    // when they merely restore the previous level after a rest.
    let first_word = b.vocal_start_ms >= onset - 800 && sings_before(b, (onset + 400) as f64);
    if m.kind == TransitionKind::MixRampFade && m.in_delay_ms > 0 && hit <= before + 3.0 && at - m.in_heard_ms() < 2500 {
        return;
    }
    if m.kind == TransitionKind::ReverbWash && hit <= before + 3.0 && (at - m.in_heard_ms() < 1500 || first_word) {
        return;
    }
    let available = room.in_dur - m.in_start_ms + m.in_delay_ms;
    let limit = if fixed { m.duration_ms } else { room.max_len.min(available) };
    // A band can enter on the last beat of the blend. The overlap
    // stays bounded even if the fader continues on the incoming deck.
    let late = limit - at < 2200;
    let mut start_ms = (at + if late { 350 } else { 650 }).min(limit);
    let mut solo = late && (!fixed || m.echo.is_some() || bass > 0.9) && ratio > 7.0 && hit > before + 5.0
        && [1000, 1400].into_iter().all(|dt| head.db(onset + dt, 3).is_some_and(|db| db > hit - 6.0));
    // Releasing through a rest would exaggerate the next accent.
    // Hold through the second hit unless a vocal needs to come up.
    if !fixed && ratio > 10.0 && hit > before + 8.0 && !sings_before(b, (onset + 3200) as f64) {
        for dt in (1400..=2800).step_by(STEP as usize) {
            if at + dt + 600 > limit {
                break;
            }
            let t = onset + dt;
            if head.db(t - 1000, 5).zip(head.db(t, 5)).is_some_and(|(x, y)| y > x + 7.0 && y > hit - 4.0) {
                start_ms = at + dt + 600;
                solo = true;
                break;
            }
        }
    }
    // When the voice filter opens onto a much louder band, keep
    // the quiet pickup audible right up to the attack. A late cut
    // can then absorb the entrance without burying the lead-in.
    let exposed = m.kind == TransitionKind::MixRampFade && m.vocal_duck.is_some() && b.vocals.is_empty()
        && before < -22.0 && hit > before + 10.0;
    // Two bands can open at once when the bass changes hands just
    // as the voice filter lifts. Release the trim across that opening.
    if m.kind == TransitionKind::MixRampFade && before < -20.0 && hit > before + 6.0
        && b.vocals.is_empty() && m.bass_swap.is_some() {
        if let Some(duck) = m.vocal_duck.filter(|d| d.until_ms > start_ms && d.until_ms < limit - 1800) {
            start_ms = duck.until_ms;
        }
    }
    let release_limit = if solo || exposed { available.min(limit + SOLO_RELEASE_MS) } else { limit };
    let rise = 10.0 * ratio.log10();
    let mut depth = if exposed { rise.min(12.0) } else { (rise - 2.0).min(10.0) };
    let ms_per_db = if exposed { 500.0 } else { 320.0 };
    let release = |db: f64| (start_ms + (db * ms_per_db) as i64).min(release_limit);
    if !exposed && sings_before(b, m.in_start_ms as f64 + m.in_song_ms(release(depth) as f64)) {
        depth = depth.min(if solo && hit > before + 12.0 { 7.0 } else { 5.5 });
    }
    let end_ms = release(depth);
    // Let an isolated note speak when it is already quieter than
    // the outgoing phrase and fades straight back into silence.
    if hit < before && end_ms > m.duration_ms {
        let landing = m.in_start_ms + m.in_song_ms(end_ms as f64) as i64;
        if head.db(landing, 5).is_some_and(|db| db < hit - 8.0) {
            return;
        }
    }
    if end_ms < start_ms + 550 {
        return;
    }
    depth = depth.min((end_ms - start_ms) as f64 / 200.0);
    if end_ms > m.duration_ms {
        m.lengthen(end_ms.min(limit));
    }
    let lead = if exposed { 250 } else { 700 };
    let approach = Window { start_ms: (at - lead).max(0), end_ms: at };
    m.fader_ride = Some(FaderRide { approach: Some(approach), outgoing: false, window: Window { start_ms, end_ms }, db: -depth as f32 });
}

/// Listen past a pickup. Two 400 ms windows confirm that the band is
/// back. Favor a third so the return can taper underneath the phrase.
/// A deep rest followed by a short answer gets the earlier release.
fn recovery(head: &Levels, end: i64, target: f32, horizon: i64, deep: bool) -> Option<(i64, i64)> {
    for dt in (0..horizon).step_by(STEP as usize) {
        let sustained = |offset| head.db(end + dt + offset, 2).is_some_and(|x| x > target - 2.0);
        if head.db(end + dt, 2).is_some_and(|x| x > target) && sustained(400) {
            if sustained(800) {
                return Some((dt, 800));
            }
            if deep {
                return Some((dt, 400));
            }
        }
    }
    None
}

/// A cue in the rest between two notes stacks the opening on the
/// returning chord. Start on the 400 ms of sound before the rest,
/// keeping the outgoing endpoint and the first word on each deck.
fn catch_answer(m: &mut TransitionPlan, tail: &Levels, a: &TrackAnalysis, before: f32, room: Room) -> bool {
    let at = m.out_start_ms;
    let lead = 1400;
    if m.kind != TransitionKind::MixRampFade || m.in_delay_ms != 0 || m.in_fade_start_ms != 0
        || m.out_tail.is_some() || m.vocal_duck.is_some() || m.mid_dip.is_some() || m.highs_in.is_some()
        || m.duration_ms + lead > room.max_len || m.in_start_ms + m.duration_ms + lead > room.in_dur
        || at - lead < a.silence_start_ms || sings_after(a, (at - lead) as f64) {
        return false;
    }
    let (Some(note), Some(rest), Some(next)) = (tail.db(at - lead, 2), tail.db(at - 1000, 5), tail.db(at + 400, 5)) else { return false };
    if rest >= -32.0 || rest + 8.0 >= before.min(note) || next <= rest + 6.0 {
        return false;
    }
    m.out_start_ms -= lead;
    m.out_fade_end_ms += lead;
    m.duration_ms += lead;
    true
}

/// A short answer in a quiet coda can be speech that the pitch
/// tracker missed. When another sustained phrase follows, leave
/// the answer clear of the incoming singer. Both cues stay intact.
fn leave_answer_clear(m: &mut TransitionPlan, tail: &Levels, b: &TrackAnalysis, before: f32) {
    if !sings_before(b, (m.in_start_ms + 800) as f64) || m.out_fade_start_ms != 0
        || m.in_high_pass.is_some() || m.in_low_pass.is_some() || m.in_fade_end_ms <= 0 {
        return;
    }
    let latest = (m.duration_ms - m.in_fade_end_ms).min(m.out_fade_end_ms - 1000).min(6000);
    for t in (2000..=latest).step_by(STEP as usize) {
        let at = m.out_start_ms + t;
        let (Some(rest), Some(reply)) = (tail.db(at - 2000, 4), tail.db(at - 600, 3)) else { break };
        if rest > before - 4.0 || reply < before + 3.0 {
            continue;
        }
        m.in_delay_ms = t;
        m.in_fade_start_ms = t;
        m.in_fade_end_ms += t;
        m.out_fade_start_ms = t;
        if let Some(swap) = &mut m.bass_swap {
            swap.at_ms += t;
        }
        break;
    }
}

/// Start the reverb send early enough to catch the last
/// chord. The opening, faders, filters and handoff keep their timing.
fn prime(m: &mut TransitionPlan, tail: &Levels, a: &TrackAnalysis, room: Room) -> bool {
    let wash = m.kind == TransitionKind::ReverbWash && m.in_delay_ms <= 1000;
    let gap = matches!(m.kind, TransitionKind::FilterRide | TransitionKind::MixRampFade) && m.in_delay_ms == 0;
    if !(wash || gap) || m.vocal_duck.is_some() || m.highs_in.is_some() || m.out_tail.is_some() || m.mid_dip.is_some() {
        return false;
    }
    let at = m.out_start_ms;
    let lead = (room.max_len - m.duration_ms).min(if wash { 1000 } else { 1400 }).min(at - a.silence_start_ms);
    if lead < 1000 {
        return false;
    }
    let Some(note) = tail.db(at - lead, 5) else { return false };
    if !wash && tail.db(at - lead - 1000, 5).is_none_or(|db| db <= note - 5.0) {
        return false;
    }
    if wash {
        if tail.db(at + 400, 3).is_none_or(|rest| rest > note - 10.0) {
            return false;
        }
    } else {
        let (Some(rest), Some(next)) = (tail.db(at, 5), tail.db(at + 1400, 5)) else { return false };
        if rest + 7.0 > note.min(next) {
            return false;
        }
    }
    preroll(m, lead);
    if let Some(r) = &mut m.reverb {
        r.send.start_ms = 0;
    }
    true
}

/// Open the mixer earlier without moving the music or its automation.
fn preroll(m: &mut TransitionPlan, lead: i64) {
    m.out_start_ms -= lead;
    m.duration_ms += lead;
    m.in_delay_ms += lead;
    m.out_fade_start_ms += lead;
    m.out_fade_end_ms += lead;
    m.in_fade_start_ms += lead;
    m.in_fade_end_ms += lead;
    if let Some(ride) = &mut m.fader_ride {
        for w in [Some(&mut ride.window), ride.approach.as_mut()].into_iter().flatten() {
            w.start_ms += lead;
            w.end_ms += lead;
        }
    }
    match &mut m.opening {
        Some(Opening::Pickup { end_ms, .. }) => *end_ms += lead,
        Some(Opening::Lead { window, .. }) => {
            window.start_ms += lead;
            window.end_ms += lead;
        }
        _ => {}
    }
    for s in [&mut m.low_pass, &mut m.high_pass, &mut m.in_low_pass, &mut m.in_high_pass].into_iter().flatten() {
        s.start_ms += lead;
        s.end_ms += lead;
    }
    if let Some(s) = &mut m.bass_swap {
        s.at_ms += lead;
    }
    if let Some(d) = &mut m.held_back {
        d.at_ms += lead;
    }
    let bands = [&mut m.out_eq, &mut m.in_eq].into_iter().flatten().flat_map(DeckEq::windows_mut);
    let sends = [m.reverb.as_mut().map(|r| &mut r.send), m.noise.as_mut().map(|n| &mut n.window)].into_iter().flatten();
    for w in bands.chain(sends) {
        w.start_ms += lead;
        w.end_ms += lead;
    }
}

/// A loud chord can return just as the other deck finishes opening.
/// Lower it gently during the preceding rest.
fn returning_chord(m: &TransitionPlan, tail: &Levels, before: f32) -> Option<FaderRide> {
    let at = m.in_fade_end_ms;
    if at < 1200 || at > m.out_fade_start_ms {
        return None;
    }
    let cue = m.out_start_ms + at;
    let (rest, hit) = (tail.db(cue - 1200, 5)?, tail.db(cue, 5)?);
    if hit <= rest + 12.0 || hit <= before + 5.0 {
        return None;
    }
    let window = Window { start_ms: at - 900, end_ms: at + 100 };
    Some(FaderRide { approach: None, outgoing: true, window, db: -(hit - before - 3.0).min(4.0) })
}

/// A delayed fade can hand over both the bass and the midrange
/// before a quiet pickup has built up. Keep the last chord until the
/// band comes in, within the time already reserved for its tail.
fn hold_through_pickup(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, head: &Levels, before: f32) {
    let Some(tail) = m.out_tail else { return };
    let from = m.in_delay_ms;
    if m.kind != TransitionKind::MixRampFade || from <= 0 || m.out_fade_start_ms != from
        || sings_after(a, (m.out_start_ms + from) as f64) || !b.vocals.is_empty()
        || head.db(m.in_start_ms, 7).is_none_or(|db| db > before - 16.0) {
        return;
    }
    let Some(dt) = (1400..=2800).step_by(STEP as usize).find(|&dt| head.db(m.in_start_ms + dt, 3).is_some_and(|db| db > before - 6.0)) else { return };
    // The attack can fall in the last of the three blocks. Hold
    // through the first two, leaving room for the tail to decay.
    let attack = from + dt + 2 * STEP;
    let shift = (attack - from).min(tail.end_ms - m.out_fade_end_ms - STEP);
    if shift > 0 {
        // There is no competing midrange during the quiet pickup.
        // Leave the last chord intact until the fader hands it over.
        if m.mid_dip.is_some_and(|d| d.window.start_ms >= from && d.window.end_ms <= attack) {
            m.mid_dip = None;
        }
        m.out_fade_start_ms += shift;
        m.out_fade_end_ms += shift;
        if let Some(swap) = &mut m.bass_swap {
            swap.at_ms = swap.at_ms.max((attack - swap.len_ms / 2).min(m.out_fade_end_ms - swap.len_ms));
        }
    }
}

/// Catch a last note already fading away. Even when the handoff is
/// shorter than a second, keep the next singer after the last word.
fn catch_last_note(m: &mut TransitionPlan, tail: &Levels, head: &Levels, before: f32, room: Room, a: &TrackAnalysis) -> bool {
    let lead = 800.min(room.max_len - m.duration_ms).min(m.out_start_ms - a.silence_start_ms);
    if m.kind != TransitionKind::MixRampFade || lead < 500 || m.in_fade_start_ms != 0 || m.in_delay_ms != 0
        || m.vocal_duck.is_some() || m.highs_in.is_some() || m.out_tail.is_some() || m.mid_dip.is_some()
        || tail.db(m.out_start_ms, 2).is_none_or(|db| db >= before - 9.0)
        || head.db(m.in_start_ms, 4).is_none_or(|db| db <= before - 6.0) {
        return false;
    }
    m.in_fade_end_ms = m.in_fade_end_ms.min(300);
    preroll(m, lead);
    true
}

/// Forecast the largest rise across adjacent seconds, including the
/// last second before the incoming deck opens. Use the same faders and
/// song clocks as playback. A louder second beat can rule out a ramp
/// that would sound fine over a steady intro.
fn opening_rise(m: &TransitionPlan, head: &Levels, tail: &Levels, bass: f64) -> f64 {
    let gains = deck_gains(m);
    let at = m.in_heard_ms();
    let mut power = [0.0; 10];
    let mut peak = 1.0_f64;
    for dt in (-900..5500).step_by(STEP as usize) {
        let t = at + dt;
        let wall = t.max(0) as f64;
        let (x, y) = gains(wall);
        let out = m.out_start_ms + if t < 0 { t } else { m.out_heard_ms(wall) as i64 };
        let mut sum = x * x * tail.power(out).unwrap_or_default();
        if dt >= 0 {
            let time = m.in_start_ms + m.in_sample_ms(wall) as i64;
            let Some(level) = head.power(time) else { break };
            let high = bass_remaining(m, t, x, bass);
            sum += y * y * high * level;
        }
        power.rotate_left(1);
        power[9] = sum;
        if dt >= 900 {
            let prior = power[..5].iter().sum::<f64>().max(5e-6);
            peak = peak.max(power[5..].iter().sum::<f64>() / prior);
        }
    }
    peak
}

/// If the last note has already faded, an equal-power opening
/// spends most of its level change on the first beat. Start near
/// the actual note and spread the climb over the next few beats.
fn shape_opening(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels, head: &Levels) {
    let at = m.in_heard_ms();
    if m.in_fade_start_ms != at || m.in_fade_end_ms <= at || m.in_loop.is_some() || m.brake.is_some()
        || m.in_high_pass.is_some() || m.in_low_pass.is_some() || !b.vocals.is_empty() || !a.vocals.is_empty()
        || !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash | TransitionKind::BeatMatched) {
        return;
    }
    let cue = m.out_start_ms + m.out_heard_ms(at as f64).round() as i64;
    let start = m.in_start_ms + m.in_song_ms(at as f64).round() as i64;
    let Some(last) = tail.db(cue - 1000, 5) else { return };
    if at == m.in_delay_ms && !m.kind.beat_matched() && m.tempo_ratio == 1.0 && !sings_after(a, cue as f64)
        && m.vocal_duck.is_none_or(|d| d.until_ms <= at) && m.in_rates.is_empty() && m.bend.is_none() {
        let pickup = count_in(head, start, last, sings_before(b, (start + 1200) as f64));
        if let Some((lift_db, end_ms)) = pickup.filter(|&(_, end)| at + end < m.duration_ms) {
            m.opening = Some(Opening::Pickup { lift_db, end_ms: at + end_ms });
            return;
        }
    }
    let Some(first) = head.db(start, 5) else { return };
    let rise = first + m.in_gain_db - last;
    if !(-52.0..=-27.0).contains(&last) || rise < 8.0 || m.in_fade_end_ms - at > 4500 {
        return;
    }
    let bass = bass_share(m, b);
    let baseline = opening_rise(m, head, tail, bass);
    if baseline < 4.5 {
        return;
    }
    // If the original attack already cleared the first word, keep
    // it. A bounded trim can ease a loud entrance without fading
    // across the syllable. Retain any later ride the song needs.
    let first_word = b.vocal_start_ms as f64 - m.in_start_ms as f64;
    if b.vocal_end_ms > 0 && first_word >= m.in_song_ms(m.in_fade_end_ms as f64)
        && first_word < m.in_song_ms((at + 4400).min(m.duration_ms) as f64) {
        let start_ms = at + 900;
        let end_ms = (start_ms + 3000).min(m.duration_ms);
        if m.fader_ride.is_none() && end_ms > start_ms + 1000 {
            let depth = (rise - 6.0).clamp(0.0, 10.0).min((end_ms - start_ms) as f32 * 0.004);
            m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms, end_ms }, db: -depth });
            if opening_rise(m, head, tail, bass) > baseline * 0.8 {
                m.fader_ride = None;
            }
        }
        return;
    }
    // Require a material improvement over the existing plan. Try the
    // shorter fades first so the first line gets as much space as possible.
    let mut best = baseline * 0.8;
    let original = (m.opening, m.in_fade_end_ms, m.fader_ride);
    let mut choice = original;
    for span in [2400, 3400, 4400, 5400] {
        let end = (at + span).min(m.duration_ms);
        if end - at < 1400 || end < original.1 || (span > 4400 && sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end as f64))) {
            continue;
        }
        m.in_fade_end_ms = end;
        // Don't release two cuts across the same downbeat.
        m.fader_ride = original.2.filter(|g| g.outgoing || g.window.start_ms >= end || g.window.end_ms > end + 1400);
        // A quiet start can swell rapidly before the voice enters.
        // Permit a deeper initial cut only on an instrumental opening.
        let vocal = sings_before(b, m.in_start_ms as f64 + m.in_song_ms(end as f64));
        for attack in [3.0, 6.0, 0.0, -6.0, -12.0] {
            if vocal && attack < 0.0 {
                break;
            }
            m.opening = Some(Opening::Ramp { from_db: -(rise - attack).clamp(6.0, 40.0) });
            let score = opening_rise(m, head, tail, bass);
            if score < best {
                best = score * 0.94;
                choice = (m.opening, end, m.fader_ride);
            }
        }
        if best < 4.0 {
            break;
        }
    }
    (m.opening, m.in_fade_end_ms, m.fader_ride) = choice;
}

/// A brief rest can straddle the handoff even if the two-second
/// average looks healthy. Wait for a sustained return in the new
/// recording. A real stop with no answer keeps its original decay.
fn ring_through_rest(m: &mut TransitionPlan, b: &TrackAnalysis, head: &Levels) {
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let Some(body) = head.db(end - 1000, 5) else { return };
    let body = body.max(head.db(end - 1800, 5).unwrap_or(body));
    if body < -35.0 {
        return;
    }
    let depth = if m.kind == TransitionKind::ReverbWash && body < -26.0 { 5.0 } else { 7.0 };
    for dt in (-800..=800).step_by(STEP as usize) {
        let Some(rest) = head.db(end + dt, 3) else { return };
        if rest > body - depth {
            continue;
        }
        for back in ((dt + 600).max(200)..=ROOM_TAIL_MS - 400).step_by(STEP as usize) {
            let Some(answer) = head.db(end + back, 4) else { return };
            if answer < body - 5.0 || answer < rest + 7.0 {
                continue;
            }
            if end + back + 400 < b.duration_ms {
                m.room_tail_ms = back + 400;
                if let Some(r) = m.reverb.as_mut() {
                    r.landing_db = r.landing_db.map(|db| db.max(body.min(answer)));
                }
            }
            return;
        }
    }
}

/// When the beat ends on a sustained chord, let it resolve. Cutting
/// on the last tracked kick can lose the entire ending. Line up one
/// incoming downbeat without trying to lock two different tempos.
pub(super) fn closing_chord(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) -> Option<TransitionPlan> {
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
    let cue = super::moves::music_start(Some(b), room.in_dur);
    let bar = (super::bar_ms(a).round() as i64).clamp(1500, 3000);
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
    let mut m = super::blank(TransitionKind::MixRampFade, start, cue, length, "incoming downbeat under the closing chord".into());
    m.in_gain_db = super::loudness_trim(Some(a), Some(b), s);
    m.in_fade_end_ms = lead + bar;
    m.out_fade_start_ms = (lead - bar * 2 / 3).max(0);
    m.low_pass = Some(super::low_pass(m.out_fade_start_ms, length, super::SWEEP_TO_HZ_SOFT));
    if s.bass_swap {
        m.bass_swap = Some(BassSwap { at_ms: m.out_fade_start_ms, len_ms: bar, cut_hz: super::BASS_CUT_HZ });
    }
    m.takeover_ms = takeover(&m, a, b);
    Some(m)
}

/// A spoken coda can sit well below the music for several seconds.
/// Let the recording get there on its own. Holding the chorus in the
/// room through the quiet part can cover the entire closing line.
pub(super) fn quiet_coda(a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &crate::types::AutoMixSettings) -> Option<TransitionPlan> {
    if !s.filter_effects || a.exit_ms <= 0 || a.gap_ms > 0 || a.stop_ms > 0 || !a.vocals.is_empty() || !b.vocals.is_empty()
        || a.vocal_end_ms < 8000 || a.outro_bars.is_empty() || a.silence_end_ms <= a.vocal_end_ms {
        return None;
    }
    let tail = Levels::outro(a)?;
    let quiet = tail.db(a.vocal_end_ms - 8000, 40)?;
    if !(-45.0..=(a.lufs - 14.0).min(-26.0)).contains(&quiet) {
        return None;
    }
    let end = super::Ending::of(a, room.out_dur).leave(0.0).round() as i64;
    let end = end.max(a.vocal_end_ms + 3000).min(a.silence_end_ms);
    // Keep a short breath after the last word if the tail has room.
    let breath = (end - a.vocal_end_ms - 2600).clamp(350, 850);
    let at = (a.vocal_end_ms + breath).max(end - room.max_len.min(8500));
    let duration = end - at;
    let mut cue = super::moves::music_start(Some(b), room.in_dur);
    if sings_before(b, cue as f64) {
        cue = b.vocal_start_ms.max(b.silence_start_ms);
    }
    if duration < 2600 || cue + duration > room.in_dur {
        return None;
    }
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if let Some(mut blend) = lead::under_speech(a, b, &head, cue, end, room) {
        blend.in_gain_db = super::loudness_trim(Some(a), Some(b), s);
        let prior = tail.db(blend.out_start_ms - 2000, 10)?;
        settle(&mut blend, &head, &tail, prior, b, room, false);
        blend.takeover_ms = takeover(&blend, a, b);
        return Some(blend);
    }
    let prior = tail.db(at - 2000, 10)?;
    let mut m = super::blank(TransitionKind::MixRampFade, at, cue, duration, "after the last word of a quiet coda".into());
    m.in_gain_db = super::loudness_trim(Some(a), Some(b), s);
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

/// How far under the outgoing song the incoming one may be, dB, and still stand in for what an effect takes from it.
const STANDS_IN_DB: f64 = -7.0;

/// An effect takes the outgoing song's highs or its bass away to make room for the incoming song's. Where that one is
/// still too quiet to put anything in their place, the mix is only muffled or thin: the effect then waits until it is
/// there, or is left out. Rows without levels keep their effects.
pub(super) fn wait_for_the_next(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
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
    let bar = super::bar_ms(a).round() as i64;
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
pub(super) fn open_once_alone(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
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
    let bar = super::bar_ms(b).round().max(1.0) as i64;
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
pub(super) fn sag(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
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
pub(super) fn lift(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, style: crate::types::MixStyle) {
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
fn heard(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, to: i64) -> Option<Vec<(i64, f64, f64)>> {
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

fn power_of(db: f32) -> f64 {
    10f64.powf(f64::from(db) / 10.0)
}

/// An opening with a bass of its own takes it over before the landing, on a bar two, four or eight sooner, where the two
/// songs are then heard side by side for longer: whole against an old song without its bass, instead of the other way
/// round to the end.
pub(super) fn swap_sooner(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap.filter(|_| m.kind.beat_matched() && m.opening.is_none()) else { return };
    let (Some(tail), Some(head)) = (Levels::outro(a), b.head.as_ref()) else { return };
    let head = Levels { start: 0, data: &head.levels };
    let bar = super::bar_ms(b);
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
pub(super) fn swap_once_free(m: &mut TransitionPlan, a: &TrackAnalysis) {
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
/// How much more bass there is on the beat a bass line comes in on than on the ones before, dB.
const ARRIVES_DB: f32 = 10.0;

/// How well the old song leaves `m`, 0 to 1: a DJ takes a song out while it is still going, and slowly, over the next
/// one's own bass. One that runs out by itself, or is gone as soon as the bass has changed hands, only ends. None
/// without levels.
pub(super) fn leaves_playing(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
    let tail = Levels::outro(a)?;
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    // One left on low is let go over bars more ([`super::Matched::finished`]).
    let end = m.out_tail.map_or(m.out_fade_end_ms, |t| t.end_ms.min(m.out_fade_end_ms + (super::LET_GO_BARS.0 * super::bar_ms(a)) as i64));
    let gone = m.out_start_ms + m.out_heard_ms(end as f64) as i64;
    let before = tail.db(m.out_start_ms + m.out_heard_ms(m.in_heard_ms() as f64) as i64 - LANDED_MS, 40)?;
    let then = tail.db(gone - 5 * STEP, 15).unwrap_or(f32::NEG_INFINITY);
    let on = if then >= before - PLAYS_ON_DB.0 || answers_ending(m, a, b, &tail) {
        1.0
    } else {
        f64::from((then - before + PLAYS_ON_DB.1) / (PLAYS_ON_DB.1 - PLAYS_ON_DB.0)).clamp(0.0, 1.0)
    };
    let after = ((end - swap) as f64 / LEAVES_OVER_MS).clamp(0.0, 1.0);
    Some((0.4 + 0.6 * on) * after)
}

/// A quiet riff that blooms into a full band. Keep the whole intro
/// and check that the change in level lasts beyond the first crash.
fn band_entry(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<i64> {
    let at = m.bass_swap.map(|x| x.at_ms + x.len_ms)?;
    let ride = m.fader_ride?;
    if a.exit_ms <= 0 || m.out_loop.is_some() || m.in_loop.is_some()
        || m.in_start_ms > b.silence_start_ms + super::bar_ms(b) as i64
        || ride.outgoing || ride.db <= 0.0
        || sings_before(b, (b.intro_end_ms + 2_000) as f64)
    {
        return None;
    }
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if head.db(b.silence_start_ms, 5)? > b.lufs - 6.0 { return None; }
    let next = m.in_start_ms as f64 + m.in_song_ms(at as f64);
    ((next - b.intro_end_ms as f64).abs() <= 2.0 * STEP as f64
        && pickup_rise(b, m.in_start_ms, b.intro_end_ms)? >= 6.0
        && fades_away(a, a.exit_ms - 1_000, a.silence_end_ms)).then_some(at)
}

/// Prefer a measured window that still has drums to trade at the
/// entrance. Moving a finished transition would lose its beat lock.
pub(super) fn late_band(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let Some(at) = band_entry(m, a, b) else { return 0.0 };
    let end = m.out_start_ms as f64 + m.out_heard_ms(at as f64);
    ((end - a.exit_ms as f64) / super::bar_ms(a)).clamp(0.0, 1.0)
}

/// At a sudden stop the bass swap may be the very end of the fade.
/// A vocal duck there hides the start of the new line and still clips
/// the held note. Play the quiet pickup later by whole bars and let
/// just the room under the new voice carry the old note.
fn answer_shout(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    use super::{ear, moves};
    let swap = m.bass_swap?;
    let end = swap.at_ms + swap.len_ms;
    if m.vocal_duck?.until_ms != end || m.out_fade_end_ms != end || end - m.out_fade_start_ms > 2 * STEP
        || m.kind != TransitionKind::BeatMatched || m.out_tail.is_some() || m.out_unsung_from_ms.is_some()
        || m.held_back.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.noise.is_some()
        || m.brake.is_some() || m.roll.is_some() || m.echo.is_some() || m.reverb.is_some()
        || a.gap_ms > 0 || room.slows.is_some() || a.vocal_end_ms <= m.out_start_ms
        || super::bar_beats(b) != 4 || !(60.0..=240.0).contains(&b.intro_bpm) || b.vocal_end_ms <= b.vocal_start_ms {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let gap = b.vocal_start_ms - m.in_start_ms;
    let first = m.wall_of_in_song(gap as f64).round() as i64;
    if gap < 2 * beat || first >= end || first < m.in_fade_start_ms && gap > 2 * bar as i64
        || moves::lead_from(b, m.in_start_ms)?.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64
        || b.head.as_ref()?.part(ear::DRUMS).is_empty()
        || !moves::no_drums(b, m.in_start_ms as f64, (b.vocal_start_ms + beat) as f64) {
        return None;
    }
    let last = super::held_word(a).or_else(|| {
        (a.stop_ms > 0 && a.stop_ms.abs_diff(a.vocal_end_ms) <= beat as u64).then_some(a.stop_ms)
    })?;
    let release = m.wall_of_out_heard((last - m.out_start_ms) as f64).round() as i64;
    if release < end || release > end + 3 * beat || !moves::sings_over(a, a.tail.as_ref(), true, (last - STEP) as f64, 12.0)? {
        return None;
    }
    let shift = ((m.in_song_ms(release as f64) - gap as f64 - STEP as f64 / 2.0) / bar).ceil() * bar;
    let delay = m.wall_of_in_song(shift).round() as i64;
    let fade = (m.in_fade_end_ms - m.in_fade_start_ms).min(gap - beat);
    if delay < m.in_delay_ms || delay > swap.at_ms || fade <= 0 || delay + fade > end { return None; }
    let mut q = m.clone();
    q.in_delay_ms = delay;
    q.in_fade_start_ms = delay;
    q.in_fade_end_ms = delay + fade;
    q.out_fade_start_ms = if a.stop_ms > 0 { end - beat / 2 } else { end };
    q.out_fade_end_ms = release + STEP / 2;
    q.lengthen(end + 8 * beat);
    let line = q.wall_of_in_song(gap as f64).round() as i64;
    if line < release - STEP / 2 || line > release + 3 * beat || q.duration_ms - delay > room.max_len
        || q.out_start_ms as f64 + q.out_held_ms() > room.out_dur as f64
        || q.in_start_ms as f64 + q.in_song_ms(q.duration_ms as f64) > room.in_dur as f64 {
        return None;
    }
    q.vocal_duck = None;
    q.low_pass = None;
    let send = Window { start_ms: (release - 2 * beat).max(0), end_ms: release - STEP / 2 };
    q.reverb = Some(Reverb { send, decay_s: 2.5, wet_db: -6.0, low_cut_hz: 340.0, freeze_ms: 0,
        phrase_db: None, landing_db: None, fill_break: false });
    q.takeover_ms = takeover(&q, a, b);
    q.reason = "beat-matched, the first word answers the last held note".into();
    Some(q)
}

/// Let the last note ring over a solo opening or keep a closing
/// response over the incoming band until the refrain repeats.
pub(super) fn finish_response(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    use crate::types::BandMove;
    if let Some(reply) = answer_shout(m, a, b, room) {
        *m = reply;
        return;
    }
    if m.out_tail.is_none() || m.low_pass.is_none() || m.out_eq.is_none() || m.held_back.is_some()
        || m.out_unsung_from_ms.is_some() || a.vocal_end_ms < a.exit_ms || !a.vocals.is_empty()
    {
        return;
    }
    let Some(at) = band_entry(m, a, b) else { return };
    let bar = super::bar_ms(a).round() as i64;
    let exit = m.wall_of_out_heard((a.exit_ms - m.out_start_ms) as f64) as i64;
    let end = at + 2 * bar;
    if !(bar..=2 * bar).contains(&(exit - at)) || end > m.out_fade_end_ms || at < 4 * bar {
        return;
    }
    let leave = m.out_start_ms as f64 + m.out_heard_ms(end as f64);
    if super::Ending::of(a, room.out_dur).skipped(leave) > super::MAX_SKIP_MS as f64 { return; }
    m.out_fade_start_ms = at + 3 * bar / 4;
    m.out_fade_end_ms = end;
    m.out_tail = None;
    m.low_pass = None;
    let window = Window { start_ms: at / 4, end_ms: at };
    let band = |db| Some(BandMove { window, db });
    m.out_eq = Some(DeckEq { low: None, mid: band(-1.0), high: band(-0.7) });
    m.takeover_ms = takeover(m, a, b);
    m.reason += ", last refrain over the band entrance";
}

/// When the band resolves a final instrumental phrase into the next
/// singer, its own decay does the work of the fader. Scoring that as
/// running out would bring the voice in over the last few chords.
fn answers_ending(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels) -> bool {
    let bar = super::bar_ms(a);
    if ((a.exit_ms - a.vocal_end_ms) as f64) < 4.0 * bar || b.vocal_start_ms <= m.in_start_ms || b.vocal_end_ms <= b.vocal_start_ms {
        return false;
    }
    let release = m.wall_of_out_heard((a.exit_ms - m.out_start_ms) as f64);
    let lead = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    // Both songs must be up through the release. Allow a beat of pickup
    // or up to a phrase of the new riff before the first full voice.
    (release - 0.25 * bar..=release + 4.0 * bar).contains(&lead)
        && release >= m.in_fade_end_ms as f64 + bar && release + bar <= m.out_fade_end_ms as f64
        && release <= m.out_fade_start_ms as f64 + bar
        && !m.held_back.is_some_and(|h| h.part == Part::Voice && h.at_ms as f64 > lead)
        && tail.db(a.exit_ms - 5 * STEP, 5).is_some_and(|db| db >= a.lufs - 3.0)
        && super::moves::sings_over(b, b.head.as_ref(), false, (b.vocal_start_ms + STEP) as f64, super::moves::LEAD_UNDER_DB) == Some(true)
}

/// Whether the levels of an ending cover a mix that starts at `at` ms of the song, and what is weighed before it; true
/// without any.
pub(super) fn measured_from(a: &TrackAnalysis, at: i64) -> bool {
    Levels::outro(a).is_none_or(|tail| at - LANDED_MS >= tail.start)
}

/// Whether the old song still plays at `end` ms into `m`, by its recording.
pub(super) fn plays_on(m: &TransitionPlan, a: &TrackAnalysis, end: i64) -> bool {
    let level = |t: i64, blocks| Levels::outro(a)?.db(m.out_start_ms + m.out_heard_ms(t as f64) as i64, blocks);
    level(m.in_heard_ms() - LANDED_MS, 40).zip(level(end - 5 * STEP, 5)).is_some_and(|(before, then)| before - then < PLAYS_ON_DB.1)
}

/// From how far under its own level an ending counts as still playing, wholly and at all, dB; and how long it is heard
/// after the swap, ms.
const PLAYS_ON_DB: (f32, f32) = (5.0, 10.0);
const LEAVES_OVER_MS: f64 = 8_000.0;

/// Where both leads sing in `m`, every [`STEP`], ms into it, while the old song is not gone and the new one's singer is
/// not held back.
fn sing_together<'m>(m: &'m TransitionPlan, a: &'m TrackAnalysis, b: &'m TrackAnalysis) -> impl Iterator<Item = i64> + 'm {
    let end = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
    let start = m.held_back.filter(|h| h.part == Part::Voice).map_or(m.in_heard_ms(), |h| h.at_ms);
    (start + STEP / 2..end).step_by(STEP as usize).filter(move |&t| m.out_sung(t as f64) && super::moves::both_lead(m, a, b, t as f64))
}

/// Keep the outgoing backing through the handoff. Its lead may leave
/// during a rest if it would otherwise return over the incoming verse.
pub(super) fn part_singers(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, together: i64) -> bool {
    let Some(swap) = m.bass_swap.filter(|_| super::can_hold_singers() && m.kind.beat_matched() && m.out_loop.is_none()) else { return false };
    let place = |t: i64| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    let sings = |t: i64, db: f32| super::moves::sings_over(a, a.tail.as_ref(), true, place(t), db);
    // A synth or a stray shout can leak into the vocal channel. Only
    // remove a returning lead that carries the melody for several beats.
    let Some(tail) = a.tail.as_ref() else { return false };
    let voice = tail.part(super::ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    let band = tail.part(super::ear::BAND);
    let i = |t| ((place(t) - start as f64) / STEP as f64).max(0.0) as usize;
    let end = i(m.out_fade_end_ms).min(voice.len());
    let lead = |&j: &usize| voice[j] <= band[j] && -0.5 * f32::from(voice[j]) >= a.lufs - super::moves::LEAD_UNDER_DB;
    let returns = |&t: &i64| (i(t)..end).filter(lead).nth(5).is_some();
    let quiet = |&t: &i64| sings(t, trust::REST_DB) == Some(false);
    let from = (swap.at_ms - PARTS_BEFORE_MS).max(0);
    let rest = (from..m.out_fade_end_ms).step_by(STEP as usize).find(quiet).filter(returns);
    // A verse can start several bars before the bass changes. If the
    // last line runs through it, try the gap just before the verse.
    let rest = rest.or_else(|| {
        let bar = super::bar_ms(a).min(m.duration_ms as f64) as i64;
        if together > swap.at_ms - bar || together >= from { return None; }
        let start = (m.in_heard_ms() - bar).max(together - 3 * bar).max(0);
        (start..=together).rev().step_by(STEP as usize).find(quiet).filter(returns)
    });
    let Some(rest) = rest else { return false };
    // Brass can leak into the vocal channel. Before the incoming fade
    // is over, keep a full bar of the outgoing refrain unless a lead
    // enters before its last word. Leave room for short tags as usual.
    let bar = super::bar_ms(a);
    if rest < m.in_fade_end_ms && (swap.at_ms - rest) as f64 >= bar && sings_after(a, place(rest))
        && (i(rest)..end).filter(lead).count() as f64 * STEP as f64 >= bar
    {
        let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64);
        let until = m.in_start_ms + m.in_song_ms(last.min(m.out_fade_end_ms as f64)).round() as i64;
        let measured = b.head.as_ref().is_some_and(|e| e.part(super::ear::VOICE).len() as i64 * STEP >= until);
        if measured && b.vocal_start_ms >= until && b.vocal_end_ms > b.vocal_start_ms
            && super::moves::lead_from(b, m.in_start_ms).is_none_or(|t| t >= until)
        {
            return false;
        }
    }
    m.out_unsung_from_ms = Some(place(rest).round() as i64);
    true
}

/// How long before the bass changes hands the old singer may have had the last word, ms.
const PARTS_BEFORE_MS: i64 = 2_000;

/// The early exit has a shortened copy of the old vocal timeline.
/// Check what would actually be cut against the untrimmed recording.
pub(super) fn cuts_refrain(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let data = tail.part(super::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
    let bar = super::bar_ms(a);
    let end = super::faded_out(m).1.round() as i64;
    if ((a.silence_end_ms - end) as f64) < 2.0 * bar { return false; }
    let start = m.out_start_ms + m.out_heard_ms(m.out_fade_start_ms as f64).round() as i64;
    let strong = |t| voice.db(t, 4).is_some_and(|db| db >= a.lufs - 8.0);
    if let Some(off) = m.out_unsung_from_ms {
        // Removing the lead over a rest is fine. Don't leave several
        // bars of bare backing either side of the change in rhythm.
        let Some(swap) = m.bass_swap else { return false };
        let free = swap.at_ms + swap.len_ms;
        let old = m.out_start_ms + m.out_heard_ms(free as f64).round() as i64;
        let answer = m.wall_of_out_heard((off - m.out_start_ms) as f64 + 2.0 * bar);
        let soon = m.in_start_ms as f64 + m.in_song_ms(answer);
        let full_phrase = (end - off) as f64 > 4.0 * bar && a.vocal_end_ms >= end && strong(start) && strong(end)
            && ((old - off) as f64 >= bar || sings_before(b, soon));
        let early = (old - off) as f64 >= 2.0 * bar && (strong(old - 4 * STEP) || strong(old));
        let both = m.held_back.is_some_and(|h| h.part == Part::Voice && h.from_ms >= free
            && (h.at_ms - h.from_ms) as f64 >= 2.0 * bar && strong(off - 4 * STEP)
            && m.out_start_ms as f64 + m.out_heard_ms(h.at_ms as f64) >= off as f64 + bar);
        return early || full_phrase || both;
    }
    let short = (end - start) as f64 <= 2.0 * bar;
    let ride = m.fader_ride.filter(|r| !r.outgoing).map_or(0.0, |r| r.db);
    let held = m.held_back.is_some_and(|h| h.part == Part::Voice && (h.at_ms - h.from_ms) as f64 >= bar);
    if strong(end - 4 * STEP) {
        // Use the words when we have them. A singer continuing after a
        // real break is different from fading down halfway through a line.
        if a.vocals.is_empty() {
            if (short || held || ride > 1.0) && (strong(end) || ride > 1.0 && strong(start)) { return true; }
        } else if a.vocals.iter().any(|v| v.start_ms < end && v.end_ms > end + STEP / 2)
            && (short || held || strong(end)) {
            return true;
        }
    }
    // Even a long fade may put a whole line under the other kit.
    let phrase = (a.vocal_end_ms - start) as f64;
    let buried = !a.vocals.is_empty() && phrase > 2.0 * bar && a.vocal_end_ms < end && (end - start) as f64 > 4.0 * bar;
    (ride < -6.0 || buried) && strong(start - 4 * STEP) && strong(start) && strong(start + bar.round() as i64)
}

fn singer_leaves(m: &TransitionPlan) -> Option<f64> {
    m.out_unsung_from_ms.map(|from| m.wall_of_out_heard(from as f64 - m.out_start_ms as f64))
}

/// If the old singer has already left, let the next singer come in
/// on the first word. Waiting for the following bar can lose the line.
pub(super) fn answer_rest(m: &mut TransitionPlan, b: &TrackAnalysis) {
    let Some(hold) = m.held_back.filter(|h| h.part == Part::Voice) else { return };
    if m.out_unsung_from_ms.is_none() || m.in_loop.is_some() || b.vocal_start_ms <= m.in_start_ms
        || b.vocal_start_ms < b.drop_ms || b.vocal_end_ms <= b.vocal_start_ms {
        return;
    }
    let onset = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    // Leave room for the old voice to fade out and the new one to
    // return. Both moves are applied in the recordings' own time.
    if onset < m.in_fade_end_ms || onset + STEP >= hold.at_ms || m.out_sung((onset - STEP) as f64)
        || m.in_song_ms(onset as f64) - m.in_song_ms(hold.from_ms as f64) < 400.0 {
        return;
    }
    m.held_back = Some(HeldBack { at_ms: onset, ..hold });
}

/// Keep short exchanges and tags held until the drop. When both
/// singers would be removed, don't trade a full opening phrase for
/// several bars of exposed backing.
pub(super) fn loses_both_leads(p: &TransitionPlan, b: &TrackAnalysis) -> bool {
    let Some(hold) = p.held_back.filter(|h| h.part == Part::Voice) else { return false };
    let Some(off) = singer_leaves(p) else { return false };
    let from = p.in_heard_ms().max(hold.from_ms);
    // Count the actual music, including any rate changes during the hold.
    let song = |t| p.in_start_ms as f64 + p.in_song_ms(t as f64);
    let (at, release) = (song(from), song(hold.at_ms));
    let bar = super::bar_ms(b);
    if p.in_loop.is_some() || off >= hold.at_ms as f64 || release - at < 2.0 * bar || b.vocal_end_ms <= b.vocal_start_ms
        || b.drop_ms > 0 && release <= (b.drop_ms + STEP) as f64
        || super::moves::first_lead(b).is_none_or(|t| t > p.in_start_ms + bar as i64) {
        return false;
    }
    // Let the exposed-voice checks hear a drumless opening when
    // there are no timed words to confirm what would be lost.
    if b.vocals.is_empty() && super::moves::opens_on_voice(b) { return false; }
    // Don't mistake an instrumental intro with isolated shouts for a verse.
    let lost = (at as i64 + STEP / 2..release as i64).step_by(STEP as usize).filter(|&t| {
        super::moves::sings_over(b, b.head.as_ref(), false, t as f64, super::moves::LEAD_UNDER_DB) == Some(true)
    });
    let missing = lost.count() as f64 * STEP as f64;
    missing >= 2.0 * bar && missing >= 0.5 * (release - at)
}

/// On a near tie prefer the original recording. A long stretch of
/// separated backing exposes vocal remnants, especially when both
/// decks have had their singer removed.
pub(super) fn separation_cost(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let wait = m.held_back.filter(|h| h.part == Part::Voice && h.at_ms > h.from_ms).map_or(0.0, |h| {
        super::SHORTEN_COST + super::SOONER_COST * (h.at_ms - h.from_ms) as f64 / 1000.0
    });
    let Some(at) = singer_leaves(m) else { return wait };
    // The old lead is most exposed before the bass changes hands
    // or when the next singer has yet to come in.
    let before_bass = m.bass_swap.map_or(0.0, |s| ((s.at_ms - PARTS_BEFORE_MS) as f64 - at).max(0.0));
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).max(m.in_delay_ms as f64);
    let exposed = (first.min(m.out_fade_end_ms as f64) - at).clamp(0.0, 12_000.0);
    let early = super::SHORTEN_COST * (1.0 + (before_bass + exposed) / 1000.0);
    // Count at most a phrase. Charging the whole decay makes it
    // cheaper to bury the next line behind a slow fade instead.
    let tail = (m.out_fade_end_ms as f64 - at).clamp(0.0, 4.0 * super::bar_ms(a));
    let both = if wait > 0.0 && tail > 0.0 { super::SHORTEN_COST } else { 0.0 };
    early + wait + both + super::SOONER_COST * tail / 1000.0
}

/// Two singers at one level are heard as a clash, a line of one with the other well under it is not: until the bass
/// changes hands the new song's voice band is let down for the old one. The old one's never is, or its line is heard cut.
pub(super) fn keep_voices_apart(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap.filter(|_| m.kind.beat_matched()) else { return };
    let gone = swap.at_ms + swap.len_ms;
    let gone = singer_leaves(m).map_or(gone, |at| gone.min(at.round() as i64));
    let both = sing_together(m, a, b).filter(|&t| t < gone).count() as i64 * STEP;
    if both as f64 > 1000.0 * CROWD_S {
        let beat = (super::bar_ms(b) / f64::from(b.beats_per_bar.max(1))) as i64;
        m.vocal_duck = Some(VocalDuck { until_ms: gone, release_ms: beat.max(super::VOCAL_RELEASE_MS).min(gone), db: super::SECOND_VOICE_DB, hz: super::VOCAL_DUCK_HZ });
    } else if m.out_unsung_from_ms.is_some() || super::moves::lead_overlap(m, a, b) < CROWD_S {
        // Not from an opening with nobody singing in it.
        m.vocal_duck = None;
    }
}

/// Hold the incoming singer through the overlap. Return the number of seconds of singing lost.
/// `clash` gives the first and last moments the two leads compete, in mix time.
pub(super) fn hold_singer(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, clash: Option<(i64, i64)>) -> f64 {
    if !super::can_hold_singers() || !m.kind.beat_matched() || m.held_back.is_some() {
        return 0.0;
    }
    let (first, last) = match clash {
        Some(clash) => clash,
        None => {
            let mut both = sing_together(m, a, b);
            let Some(first) = both.next() else { return 0.0 };
            let (last, length) = both.fold((first, STEP), |(_, length), t| (t, length + STEP));
            if length <= (1000.0 * CROWD_S) as i64 { return 0.0; }
            (first, last)
        }
    };
    // The ear still charges for the trace a removed singer can leave.
    // Don't remove the new lead just to hide that trace too.
    if !m.out_sung(first as f64 + 1000.0 * super::CLASH_LEAST_S) {
        return 0.0;
    }
    let song = m.in_start_ms as f64 + m.in_song_ms((last + STEP / 2) as f64);
    let beat = super::bar_ms(b) / f64::from(b.beats_per_bar.max(1));
    let Some(bar) = b.intro_bars.iter().map(|x| x.start_ms as f64).find(|&t| t >= song - 0.5 * beat) else { return 0.0 };
    let downbeat = (m.wall_of_in_song(bar - m.in_start_ms as f64).round() as i64).min(m.duration_ms);
    // The next line can start before the downbeat. Release in a measured
    // rest after the clash. sings_over also checks the neighboring blocks.
    let at_ms = (last + STEP..downbeat).step_by(STEP as usize).find(|&t| {
        let ms = m.in_start_ms as f64 + m.in_sample_ms(t as f64);
        super::moves::sings_over(b, b.head.as_ref(), false, ms, super::moves::LEAD_UNDER_DB) == Some(false)
    }).unwrap_or(downbeat);
    let sung = (m.in_heard_ms()..at_ms).step_by(STEP as usize).filter(|&t| super::moves::next_leads(m, b, t as f64));
    // From just before the first word: what plays until then has no voice in it, only what the network takes for one.
    let (first, missed) = sung.fold((first, 0), |(start, count), t| (start.min(t), count + 1));
    let from_ms = (first - (beat / m.tempo_ratio) as i64).max(0);
    m.held_back = Some(HeldBack { part: Part::Voice, from_ms, at_ms, db: -60.0 });
    m.vocal_duck = None;
    f64::from(missed) * STEP as f64 / 1000.0
}

/// When the bass has already changed hands before a muted first word,
/// start the whole intro later. Keep the bass exchange on its beat and
/// let the first line arrive as the old deck closes.
pub(super) fn after_fade(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beats: &super::warp::Kept) -> Option<TransitionPlan> {
    let hold = m.held_back.filter(|h| h.part == Part::Voice && h.at_ms - h.from_ms >= LATER_LEAST_MS)?;
    let swap = m.bass_swap?.at_ms;
    if m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.opening.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_eq.is_some() || m.out_eq.is_some()
        || m.in_low_pass.is_some() || m.mid_dip.is_some()
    {
        return None;
    }
    let first = (b.vocal_start_ms - m.in_start_ms) as f64;
    let end = m.in_song_ms(m.out_fade_end_ms as f64);
    if first < m.in_song_ms(swap as f64) || first >= end || b.vocal_end_ms <= b.vocal_start_ms
        || m.in_song_ms(hold.from_ms as f64) > first + STEP as f64 || m.in_song_ms(hold.at_ms as f64) < first + STEP as f64
        || b.drop_ms > 0 && (0.0..=end).contains(&((b.drop_ms - m.in_start_ms) as f64))
        || super::moves::first_lead(b)? < b.vocal_start_ms - 3 * STEP
    {
        return None;
    }
    // A window that mutes the incoming singer can look much better once
    // unmuted. Don't promote one that cuts through the old singer's line.
    let old_lead = |ms| super::moves::sings_over(a, a.tail.as_ref(), true, ms, super::moves::LEAD_UNDER_DB) == Some(true);
    let stop = m.out_start_ms as f64 + m.out_held_ms();
    if old_lead(stop - STEP as f64) && old_lead(stop + (2 * STEP) as f64) {
        return None;
    }
    let bar = super::bar_ms(b);
    let bars = ((end - first) / bar).round();
    if !(1.0..=2.0).contains(&bars) {
        return None;
    }
    // The incoming stretcher needs to be running when the bend begins.
    let delay = m.wall_of_in_song(bars * bar).round() as i64;
    if delay < m.in_heard_ms() + LATER_LEAST_MS || delay > swap - super::MIN_FADE_MS || m.bend.is_some_and(|bend| delay > bend.start_ms) {
        return None;
    }
    let mut q = m.clone();
    q.in_delay_ms = delay;
    (q.in_fade_start_ms, q.in_fade_end_ms) = (delay, swap);
    q.vocal_duck = None;
    q.held_back = None;
    if q.wall_of_in_song(first) < (m.out_fade_end_ms - 2 * STEP) as f64 || !super::warp::entrance_holds(&q, beats, swap as f64) {
        return None;
    }
    let beat = (super::bar_ms(a) / super::bar_beats(a) as f64) as i64;
    let end = q.out_start_ms as f64 + q.out_heard_ms(q.out_fade_end_ms as f64);
    if old_lead(end - beat as f64) {
        q.out_fade_start_ms = q.out_fade_start_ms.max(q.out_fade_end_ms - 3 * beat);
    }
    q.reason += ", first line after the fade";
    Some(q)
}

/// A studio fade can repeat a chorus through a quiet solo entrance.
/// Wait out the repeat and let the last accent ring into the new voice.
pub(super) fn after_refrain(m: &TransitionPlan, a: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let Opening::Lead { window, from_db, to_db } = m.opening? else { return None };
    if m.out_tail.is_none() || m.vocal_duck.is_none() || window.start_ms != m.in_delay_ms
        || m.in_delay_ms == 0 || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some()
        || a.exit_ms <= 0 || !a.vocals.is_empty() || a.gap_ms > 0 || a.stop_ms > 0 {
        return None;
    }
    let bar = super::bar_ms(a).round() as i64;
    let beat = bar / super::bar_beats(a);
    if !(300..=800).contains(&beat) || a.vocal_end_ms < a.exit_ms + 2 * bar { return None; }
    let voice = a.tail.as_ref()?.part(super::ear::VOICE);
    let lead = Levels { start: (a.duration_ms - voice.len() as i64 * STEP).max(0), data: voice };
    let first = m.out_start_ms + m.in_delay_ms;
    if lead.db(first, 3)? < a.lufs - super::moves::LEAD_UNDER_DB { return None; }
    let end = super::fades_out(a, first as f64)?;
    let at = a.outro_bars.iter().find(|x| {
        let t = x.start_ms;
        if t < first || t as f64 >= end || t > a.silence_end_ms.min(room.out_dur)
            || x.repeat4.is_none_or(|v| v < 0.65) || x.pulse < 0.5 || x.voice < 0.5 {
            return false;
        }
        let line = lead.db(t - 3 * beat, 3);
        let rest = lead.db(t - 2 * STEP, 2);
        line.zip(rest).is_some_and(|(sung, quiet)| sung > a.lufs - super::moves::LEAD_UNDER_DB && quiet < sung - 8.0)
    })?.start_ms;
    let delay = at - m.out_start_ms;
    let length = window.end_ms - window.start_ms;
    let fade = delay - beat / 2;
    if delay < 3 * beat || delay + length + beat > m.duration_ms
        || super::Ending::of(a, room.out_dur).skipped((m.out_start_ms + fade) as f64) > super::MAX_SKIP_MS as f64 {
        return None;
    }
    let mut next = super::blank(TransitionKind::ReverbWash, m.out_start_ms, m.in_start_ms, m.duration_ms,
        "first line after the fading refrain".into());
    next.fade_curve = FadeCurve::SineSquared;
    next.in_delay_ms = delay;
    next.in_gain_db = m.in_gain_db;
    next.out_gain_db = m.out_gain_db;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = delay + super::DECLICK_MS as i64;
    next.out_fade_start_ms = fade - 3 * beat / 4;
    next.out_fade_end_ms = fade;
    next.opening = Some(Opening::Lead { window: Window { start_ms: delay, end_ms: delay + length }, from_db, to_db });
    next.reverb = Some(Reverb {
        send: Window { start_ms: delay - 3 * beat, end_ms: fade }, decay_s: 2.1, wet_db: -3.0, low_cut_hz: 310.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    Some(next)
}

/// A riser should arrive before the first word. If the verse itself
/// starts the build, thin the old band on the way in instead.
pub(super) fn clear_riser(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_duration: i64, max_change: f64) {
    use crate::types::{BandMove, Tail};
    let (Some(noise), Some(swap), Some(ride)) = (m.noise, m.bass_swap, m.fader_ride) else { return };
    if m.held_back.is_some() || m.out_unsung_from_ms.is_some() || m.out_tail.is_some() || m.in_eq.is_some()
        || m.reverb.is_some() || m.echo.is_some() || m.in_loop.is_some() || m.out_loop.is_some()
        || m.low_pass.is_none() || m.high_pass.is_none() || ride.outgoing || b.vocal_end_ms <= b.vocal_start_ms
        || b.vocal_start_ms <= m.in_start_ms || b.drop_ms <= b.vocal_start_ms {
        return;
    }
    let line = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let first = noise.window.start_ms;
    let hit = noise.window.end_ms;
    let drum = (super::bar_ms(a) / super::bar_beats(a) as f64 / m.out_ratio_at(m.in_delay_ms as f64)).round() as i64;
    if !(250..=800).contains(&drum) { return; }
    let eq = |window, mid, high| {
        let band = |db| Some(BandMove { window, db });
        Some(DeckEq { low: None, mid: band(mid), high: band(high) })
    };
    if let Some(mut pickup) = verse::line_at_drop(m, a, b, out_duration, max_change) {
        pickup.takeover_ms = takeover(&pickup, a, b);
        *m = pickup;
        return;
    }

    let send = if line < first && ride.db < 0.0 && m.out_glide.is_some() && m.out_eq.is_some() {
        // A drumless pickup under a final guitar riff. Keep the low
        // pulse until the swap, without another sweep over the singer.
        let entry = m.in_delay_ms;
        let until = swap.at_ms + swap.len_ms;
        if m.in_start_ms > 2 * STEP || entry < drum || !(drum..=4 * drum).contains(&(line - entry))
            || m.out_fade_start_ms < entry + 12 * drum || until < entry + 20 * drum || until > m.duration_ms
            || a.vocal_end_ms.abs_diff(m.out_start_ms + m.out_heard_ms(entry as f64) as i64) > drum as u64
            || !super::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64)
            || a.vocals.iter().any(|v| v.end_ms > m.out_start_ms + m.out_heard_ms(line as f64) as i64) {
            return;
        }
        let window = Window { start_ms: entry - drum / 2, end_ms: line };
        m.out_eq = eq(window, -5.0, -3.0);
        m.fader_ride = None;
        m.out_fade_start_ms = entry + 4 * drum;
        m.out_fade_end_ms = entry + 9 * drum;
        m.out_tail = Some(Tail { db: -5.0, end_ms: until });
        window
    } else {
        // Double-time drums can keep hitting between syllables even
        // with the bass gone. Finish their fill before the slower line.
        let end = hit + 8 * drum;
        let out = m.out_start_ms + m.out_heard_ms(end as f64) as i64;
        if ride.db <= 0.0 || m.in_delay_ms != 0 || m.out_eq.is_some() || a.bpm < 160.0 || b.bpm > 110.0
            || a.vocal_end_ms > m.out_start_ms || first < 16 * drum || line <= swap.at_ms + 2 * drum
            || line >= hit || hit - line > 6 * drum || end > m.out_fade_start_ms || b.drop_ms - b.vocal_start_ms > 2_000
            || !super::moves::no_drums(b, m.in_start_ms as f64, m.in_start_ms as f64 + m.in_song_ms(first as f64))
            || super::Ending::of(a, if out_duration > 0 { out_duration } else { a.duration_ms }).skipped(out as f64) > super::MAX_SKIP_MS as f64 {
            return;
        }
        m.out_eq = eq(Window { start_ms: first - 2 * drum, end_ms: line }, -8.0, -12.0);
        m.out_fade_start_ms = first + drum;
        m.out_fade_end_ms = end;
        Window { start_ms: first, end_ms: line - drum }
    };
    m.noise = None;
    m.high_pass = None;
    m.low_pass = None;
    m.reverb = Some(Reverb {
        send, decay_s: 3.4, wet_db: -6.0, low_cut_hz: 370.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    m.reason = m.reason.replace("a riser into it", "clearing the band before the first line");
}

/// A wordless refrain can restart on the very beat the next singer
/// needs. Play the quiet riff leading up to that beat, leaving on a
/// measured breath. Both decks still reach the phrase on the same beat.
fn before_hum(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, voice: &Levels, duration: i64) {
    use crate::types::BandMove;
    let (Some(first), Some(ride)) = (b.intro_bars.first(), m.fader_ride) else { return };
    let entry = m.in_delay_ms;
    let cue = first.start_ms;
    let riff = m.in_start_ms - cue;
    if cue < b.silence_start_ms || cue > STEP || !(4_000..=10_000).contains(&riff)
        || m.in_start_ms.abs_diff(b.vocal_start_ms) > STEP as u64 || m.in_fade_start_ms != entry
        || m.out_eq.is_some() || m.in_key.is_some() || m.bend.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.out_glide.is_some_and(|g| (g.to - 1.0).abs() > 0.03)
        || a.vocals.is_empty() || first.level_db < -15.0 || first.low_db > -15.0
        || !super::moves::no_drums(b, cue as f64, m.in_start_ms as f64) {
        return;
    }
    let delay = entry - (riff as f64 / m.tempo_ratio).round() as i64;
    let end = entry - 3 * STEP / 2;
    let leave = m.out_start_ms + m.out_heard_ms(end as f64).round() as i64;
    if delay < 0 || end < 2_000 || a.vocals.iter().any(|v| v.end_ms > leave - 600)
        || voice.db(leave - STEP * 3 / 2, 2).is_none_or(|db| db > a.lufs - 15.0)
        || voice.db(leave - 1_500, 5).is_none_or(|db| db < a.lufs - 8.0)
        || super::Ending::of(a, duration).skipped(leave as f64) > super::MAX_SKIP_MS as f64 {
        return;
    }
    m.in_start_ms = cue;
    m.in_delay_ms = delay;
    m.in_fade_start_ms = delay;
    m.in_fade_end_ms = end - 150;
    m.out_fade_start_ms = end - 600;
    m.out_fade_end_ms = end;
    m.bass_swap = Some(BassSwap { at_ms: end - 400, len_ms: 350, cut_hz: super::BASS_CUT_HZ });
    m.highs_in = None;
    m.high_pass = None;
    m.low_pass = None;
    m.vocal_duck = None;
    m.noise = None;
    let window = Window { start_ms: end - 2_000, end_ms: end - STEP };
    let band = Some(BandMove { window, db: -4.0 });
    m.out_eq = Some(DeckEq { low: None, mid: band, high: band });
    m.fader_ride = Some(FaderRide { window: Window { start_ms: entry, end_ms: entry + 1_600 }, db: -1.5, ..ride });
    m.takeover_ms = Some(end);
    m.reason = m.reason.replace("a riser into it", "opening riff before the refrain returns");
}

/// An instrumental outro can keep its beat under the next verse. When
/// a long run-up to the drop buries that verse, open on its first word
/// and move the outgoing band behind it. Neither playback clock moves.
pub(super) fn open_verse(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, out_duration: i64) {
    use crate::types::BandMove;
    let Some(swap) = m.bass_swap else { return };
    let Some(noise) = m.noise else { return verse::release_stop(m, a, b) };
    if b.vocal_end_ms <= b.vocal_start_ms
        || b.head.as_ref().is_none_or(|head| head.part(super::ear::VOICE).is_empty())
        || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some() || m.out_unsung_from_ms.is_some()
        || m.in_eq.is_some() || m.in_high_pass.is_some() || m.in_low_pass.is_some() || m.out_tail.is_some()
        || m.reverb.is_some() || m.echo.is_some() || m.roll.is_some() || m.opening.is_some()
        || m.high_pass.is_none() || m.low_pass.is_none() {
        return;
    }
    let Some(tail) = a.tail.as_ref() else { return };
    let part = |index| {
        let data = tail.part(index);
        Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data }
    };
    let entry = m.in_delay_ms;
    let Some(first) = super::moves::first_lead(b) else { return };
    let pickup = b.vocal_start_ms.min(first) - m.in_start_ms;
    let line = m.wall_of_in_song(pickup as f64).round() as i64;
    let at = line.max(entry + STEP / 2);
    let swap_end = swap.at_ms + swap.len_ms;
    let out = |t| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
    let Some(ride) = m.fader_ride else {
        // The riser can cover a short call that precedes the beat.
        // Let the instrumental build into the call over the old groove.
        let bar = (super::bar_ms(b) / m.tempo_ratio).round() as i64;
        if m.vocal_duck.is_some() || m.out_eq.is_some() || m.highs_in.is_some()
            || first.abs_diff(b.vocal_start_ms) > (5 * STEP) as u64 || line < entry + 2 * bar
            || m.in_fade_start_ms < line + bar / 2 || m.out_fade_start_ms <= line || swap.at_ms <= line + bar
            || noise.window.start_ms >= line || noise.window.end_ms <= line || a.vocal_end_ms >= out(entry)
            || !super::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64) {
            return;
        }
        m.in_fade_start_ms = entry;
        m.in_fade_end_ms = line - bar / 4;
        let window = Window { start_ms: line - bar, end_ms: line + bar / 2 };
        let band = |db| Some(BandMove { window, db });
        m.out_eq = Some(DeckEq { low: None, mid: band(-5.0), high: band(-2.5) });
        m.noise = None;
        m.reason = m.reason.replace("a riser into it", "opening call over the old groove");
        m.takeover_ms = takeover(m, a, b);
        return;
    };
    if ride.outgoing || ride.approach.is_some() || ride.db > -6.0 || m.in_fade_end_ms - m.in_fade_start_ms < 4_000 {
        return;
    }
    let onset = out(at);
    // Timed lyrics can miss a hummed ending or a pickup before the
    // first verse. Listen to both recordings where the faders open.
    if a.vocal_end_ms > out(at - 1_000) || a.vocals.iter().any(|v| v.end_ms > out(at - 1_000))
        || (1..=6).filter(|i| super::moves::next_leads(m, b, (at + i * STEP) as f64)).count() < 5 {
        return;
    }
    let duration = if out_duration > 0 { out_duration } else { a.duration_ms };
    let voice = part(super::ear::VOICE);
    let Some(sung) = voice.db(onset, 2_000 / STEP) else { return };
    if sung > a.lufs - 12.0 {
        if sung > a.lufs - 6.0 { before_hum(m, a, b, &voice, duration); }
        return;
    }
    if b.vocal_start_ms - first > 2 * super::bar_ms(b) as i64 {
        // A sung motif introduces the verse. Keep the whole buildup,
        // easing the band back where the motif gives way to words.
        let hit = noise.window.end_ms;
        if m.out_eq.is_some() || m.highs_in.is_some() || m.vocal_duck.is_some() || m.in_fade_start_ms != entry
            || m.in_fade_end_ms >= noise.window.start_ms || hit < 2_300 || hit > m.out_fade_start_ms
            || at > entry + 2 * STEP || pickup < -2 * STEP || first < m.in_start_ms - STEP
            || b.drop_ms.abs_diff(b.vocal_start_ms) > (2 * STEP) as u64
            || (m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64) - hit as f64).abs() > 400.0 {
            return;
        }
        let window = Window { start_ms: hit - 2_300, end_ms: hit };
        let band = |db| Some(BandMove { window, db });
        m.in_fade_end_ms = entry + 140;
        m.out_eq = Some(DeckEq { low: None, mid: band(-5.0), high: band(-3.0) });
        m.fader_ride = Some(FaderRide { db: -3.0, ..ride });
        m.noise = None;
        m.reason = m.reason.replace("a riser into it", "sung pickup into the verse");
        m.takeover_ms = takeover(m, a, b);
        return;
    }
    if pickup < -2 * STEP || at + 3_000 > m.in_fade_end_ms || at + 4_000 > noise.window.start_ms
        || at + 6_000 > swap.at_ms || swap_end > m.duration_ms || ride.window.start_ms < at + 2_000
        || m.out_fade_start_ms < at + 1_000 || m.out_fade_end_ms < at + 2_000
        || b.vocal_end_ms < b.vocal_start_ms + 3_000 {
        return;
    }
    // A long guitar intro may already be audible before its singer.
    // Never close it again to make a later entrance.
    let start = (at - 3_000).max(entry);
    if start > m.in_fade_start_ms { return; }
    let release = swap_end.min(m.out_fade_end_ms);
    let clear = super::Ending::of(a, duration).skipped(out(release) as f64) <= super::MAX_SKIP_MS as f64;
    let window = Window { start_ms: (at - 1_350).max(0), end_ms: at + 180 };
    let band = |db| Some(BandMove { window, db });
    m.in_fade_start_ms = start;
    m.in_fade_end_ms = at;
    m.highs_in = None;
    m.vocal_duck = None;
    if clear {
        m.out_eq = Some(DeckEq { low: None, mid: band(-10.0), high: band(-6.0) });
        m.fader_ride = Some(FaderRide { db: -1.5, ..ride });
        m.noise = None;
        m.out_fade_start_ms = at + 900;
        m.out_fade_end_ms = release;
        m.reason = m.reason.replace("a riser into it", "first verse over the closing drums");
    } else {
        // When the drums can carry the whole transition, keep their
        // punch but leave more space for the new voice in the middle.
        let driving = [super::ear::DRUMS, super::ear::BASS].into_iter()
            .all(|i| part(i).db(onset, 2_000 / STEP).is_some_and(|db| db > a.lufs - 2.0));
        let (mid, high) = if driving { (-16.0, -7.0) } else { (-6.0, -3.0) };
        m.out_eq = Some(DeckEq { low: None, mid: band(mid), high: band(high) });
        m.fader_ride = Some(FaderRide { db: -3.0, ..ride });
        m.reason += ", first verse over the closing band";
    }
    m.takeover_ms = takeover(m, a, b);
}

/// Moving the first line back can leave two bands at full volume until
/// the last three beats. Give the incoming groove the last two bars,
/// leaving the old singer in front until the handoff.
pub(super) fn trade_last_line(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, bounds: Room, max_change: f64) {
    use crate::types::{Band, BandMove, Echo, Tail};
    let (Some(swap), Some(head)) = (m.bass_swap, &b.head) else { return };
    let end = m.out_heard_until_ms() as i64;
    let beat = (super::bar_ms(a) / super::bar_beats(a) as f64 / m.out_ratio_at(m.in_delay_ms as f64)).round() as i64;
    let free = swap.at_ms + swap.len_ms;
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    if b.vocal_start_ms < 4_000 || b.vocal_end_ms <= b.vocal_start_ms || m.brake.is_some() || m.out_glide.is_some_and(|g| g.window.end_ms > m.in_delay_ms)
        || m.in_loop.is_some() || m.out_loop.is_some() || m.roll.is_some() || m.held_back.is_some()
        || m.out_unsung_from_ms.is_some() || m.in_eq.is_some() || m.mid_dip.is_some()
        || m.opening.is_some() || m.in_low_pass.is_some() || m.in_high_pass.is_some() || m.vocal_duck.is_some()
        || m.echo.is_some() || m.reverb.is_some() || m.fader_ride.is_some_and(|r| r.outgoing || r.db < 0.0)
    {
        return;
    }
    let before = b.vocal_start_ms - 4_000;
    let level = |data: &[u8]| Levels { start: 0, data }.db(before, 4_000 / STEP);
    let (Some(intro), Some(drums)) = (level(&head.levels), level(head.part(super::ear::DRUMS))) else { return };
    if m.out_eq.is_some() {
        if let Some(q) = expose_figure(m, a, b, free, intro, drums) {
            *m = q;
        }
        return;
    }
    if let Some(q) = quiet_figure(m, a, b, intro, drums, max_change) {
        *m = q;
        return;
    }
    if !(300..=800).contains(&beat) || end - free < 8 * beat || end - m.out_fade_start_ms > 4 * beat
        || m.in_delay_ms < 2 * beat || (first - end as f64).abs() > beat as f64 {
        return;
    }
    let band = |from, to, db| BandMove { window: Window { start_ms: free.max(end - from * beat), end_ms: end - to * beat }, db };
    let room = |width, decay_s, wet_db| Reverb {
        send: Window { start_ms: end - width * beat, end_ms: end }, decay_s, wet_db, low_cut_hz: 400.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    };
    if drums >= b.lufs - 5.0 && m.out_tail.is_some() {
        if m.bend.is_some() || m.fader_ride.is_some() { return; }
        let Some(mut next) = delay_intro(m, a, b, beat, bounds.max_len) else { return };
        let delay = next.in_delay_ms - m.in_delay_ms;
        if free + delay > end - 4 * beat { return; }
        next.out_fade_start_ms = (free + delay).max(end - 7 * beat);
        next.out_fade_end_ms = end - beat / 2;
        next.out_tail = Some(Tail { db: -5.0, end_ms: end });
        next.out_eq = Some(DeckEq { high: Some(band(14, 4, -4.0)), ..Default::default() });
        let mid = band(2, -1, -3.0);
        next.in_eq = Some(DeckEq { low: None, mid: Some(mid), high: Some(band(3, 0, -2.0)) });
        let dotted = delay > 3 * beat && 3 * beat <= 2_000;
        next.echo = Some(Echo {
            delay_ms: if dotted { 3 * beat / 2 } else { beat }, feedback: 0.56, wet_db: if dotted { -3.0 } else { -5.0 }, duck: None,
            send: Some(Window { start_ms: end - beat - 300, end_ms: end - 100 }),
            band: Some(Band { low_hz: 350.0, high_hz: 6_600.0 }),
        });
        next.reverb = Some(room(3, 4.8, -3.0));
        if !super::moves::make_room(&mut next, a, b) { next.echo = None; }
        next.reason += ", one bar of drums between the voices";
        *m = next;
    } else {
        if intro < b.lufs - 4.0 {
            if !carry_quiet_verse(m, b, end, beat, intro, drums) { return; }
            // Even fully lifted, a sparse riff can be much quieter than
            // the chorus. Bring the chorus down over several bars and
            // let the singer answer on the release.
            let at = |t| m.out_start_ms + m.out_heard_ms(t as f64).round() as i64;
            let limit = bounds.out_dur.min(a.silence_end_ms);
            let last = Levels::outro(a).and_then(|tail| tail.db(at(end) - 4_000, 4_000 / STEP));
            let lifted = intro + m.in_gain_db + m.fader_ride.map_or(0.0, |r| r.db);
            if last.is_some_and(|db| db + m.out_gain_db > lifted + 8.0)
                && !sings_after(a, at(end - beat) as f64) && at(end + 2 * beat) <= limit && end + 2 * beat <= bounds.max_len
                && m.in_fade_end_ms <= end - 14 * beat && m.in_rates.is_empty() && m.out_rates.is_empty()
            {
                m.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 3 * beat, ..swap });
                m.out_fade_start_ms = end - 14 * beat;
                m.out_fade_end_ms = end;
                m.out_tail = Some(Tail { db: -7.0, end_ms: end + 2 * beat });
                m.out_eq = Some(DeckEq { low: None, mid: Some(band(16, 1, -1.5)), high: Some(band(16, 1, -8.0)) });
                m.lengthen(end + 2 * beat);
                m.takeover_ms = takeover(m, a, b);
                m.reason += ", quiet verse on the release";
                return;
            }
            // Over a quiet figure, let the last word ring out. Leave
            // one bar of the figure by itself before the first line.
            if let Some(mut next) = delay_intro(m, a, b, beat, bounds.max_len) {
                let until = end + 2 * beat;
                let at = m.out_start_ms + next.out_heard_ms(until as f64).ceil() as i64;
                if at <= limit && until + beat <= next.duration_ms && next.in_fade_end_ms <= end - 4 * beat {
                    next.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 3 * beat, ..swap });
                    next.out_fade_start_ms = end - 4 * beat;
                    next.out_fade_end_ms = end;
                    next.out_tail = Some(Tail { db: -5.0, end_ms: until });
                    next.out_eq = Some(DeckEq { low: None, mid: Some(band(6, 0, -1.5)), high: Some(band(9, 1, -5.0)) });
                    next.reverb = Some(room(4, 3.0, -5.0));
                    next.reason += ", a bar of the quiet riff before the verse";
                    *m = next;
                    return;
                }
            }
        } else if m.out_tail.is_none() || intro < b.lufs - 1.0 {
            return;
        }
        // The mid cut also turns the singer down. Leave the last
        // syllable within 9 dB of the line until the final beat.
        m.out_fade_start_ms = free.max(end - 12 * beat);
        m.out_fade_end_ms = end - beat.min(420);
        m.out_tail = Some(Tail { db: -6.0, end_ms: end });
        m.out_eq = Some(DeckEq { low: None, mid: Some(band(12, 3, -3.0)), high: Some(band(14, 4, -6.0)) });
        m.reverb = Some(room(9, 4.8, -4.0));
        m.reason += ", easing the band under the last line";
    }
}

/// Move the entire incoming deck by one of its bars. Keep the two
/// grooves locked through the extra beats, including at half time.
fn delay_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beat: i64, max_len: i64) -> Option<TransitionPlan> {
    let swap = m.bass_swap?;
    if !m.in_rates.is_empty() || !m.out_rates.is_empty() || m.highs_in.is_some()
        || m.low_pass.is_some() || m.high_pass.is_some() || m.noise.is_some() {
        return None;
    }
    let delay = (super::bar_ms(b) / m.tempo_ratio).round() as i64;
    if delay > max_len - m.duration_ms || (delay - 2 * beat).abs().min((delay - 4 * beat).abs()) > 40 { return None; }
    let mut next = m.clone();
    next.in_delay_ms += delay;
    next.in_fade_start_ms += delay;
    next.in_fade_end_ms += delay;
    if let Some(bend) = &mut next.bend {
        if bend.start_ms < m.in_delay_ms { return None; }
        bend.start_ms += delay;
        bend.end_ms += delay;
    }
    if let Some(lift) = &mut next.fader_ride {
        if lift.approach.is_some() { return None; }
        lift.window.start_ms += delay;
        lift.window.end_ms += delay;
    }
    next.bass_swap = Some(BassSwap { at_ms: swap.at_ms + delay, ..swap });
    next.lengthen(m.duration_ms + delay);
    next.takeover_ms = m.takeover_ms.map(|t| t + delay);
    // The EQ crossover may start between beats. Anchor the check on
    // a real attack, then verify every beat heard on both decks.
    let beats = super::warp::Kept::of(a, b);
    let anchor = beats.inc.iter().find(|x| x.sure && x.at_ms > m.in_start_ms)?;
    let wall = next.wall_of_in_song((anchor.at_ms - m.in_start_ms) as f64);
    if !super::warp::entrance_holds(&next, &beats, wall) { return None; }
    Some(next)
}

/// A loud hook can mask a sparse picked figure even with both faders up.
/// If the verse stays quiet, ease the hook down through the last line
/// and leave the plucks exposed before the first word. Keep the beat.
fn expose_figure(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, intro: f32, drums: f32) -> Option<TransitionPlan> {
    use crate::automix::mixer::RIDE_MOST_DB;
    use crate::types::BandMove;
    let eq = m.out_eq?;
    if eq.low.is_some() || eq.mid != eq.high || eq.mid?.window.start_ms != m.in_heard_ms() || eq.mid?.db < -3.0
        || intro >= b.lufs - 4.0 || drums >= b.lufs - 12.0 { return None; }
    let ride = m.fader_ride.filter(|r| r.approach.is_none() && r.db > 0.0 && r.window.end_ms > m.duration_ms)?;
    let swap = m.bass_swap?;
    let beat = (super::bar_ms(b) / super::bar_beats(b) as f64 / m.in_ratio_at(at as f64)).round() as i64;
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).round() as i64;
    let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    if !(300..=800).contains(&beat) || m.in_gain_db <= 0.0 || b.lufs <= -60.0 || a.lufs - b.lufs < 9.0
        || at - m.in_heard_ms() < 24 * beat || first < at || first > at + 8 * beat || last > swap.at_ms
        || m.out_fade_end_ms < at + 4 * beat || m.out_tail.is_some() || m.highs_in.is_some() || m.noise.is_some() || m.high_pass.is_some() {
        return None;
    }
    let hand = m.out_start_ms + m.out_heard_ms(at as f64).round() as i64;
    let old = Levels::outro(a)?.db(hand - 4_000, 4_000 / STEP)?;
    let short = old - (intro + m.in_gain_db + ride.db);
    if short < 6.0 { return None; }
    let mut q = m.clone();
    q.in_gain_db = (a.lufs - b.lufs).min(12.0);
    q.in_fade_end_ms = q.in_fade_end_ms.max(q.in_heard_ms() + 16 * beat);
    q.out_fade_start_ms = (at - 14 * beat).max(last - 2 * beat);
    q.out_fade_end_ms = at + 4 * beat;
    q.low_pass = None;
    let window = Window { start_ms: at - 22 * beat, end_ms: at - 7 * beat };
    let band = |db| Some(BandMove { window, db });
    q.out_eq = Some(DeckEq { low: None, mid: band(-6.0), high: band(-4.0) });
    // Account for the moving trim and the release after the overlap.
    // A single loud entrance or a missing measurement cancels the lift.
    q.fader_ride = None;
    let levels = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let mut db = (ride.db + 0.5 * short).min(RIDE_MOST_DB);
    let until = ride.window.end_ms.min(q.duration_ms + LIFT_RELEASE_MS);
    let back = until - q.duration_ms;
    db = db.min(back as f32 / LIFT_MS_PER_DB);
    {
        let gains = deck_gains(&q);
        for t in (q.in_heard_ms()..until).step_by(STEP as usize) {
            let song = q.in_start_ms + q.in_sample_ms(t as f64).round() as i64;
            if t >= first && levels.db(song, 5)? >= b.lufs - LIFT_FREE_DB { return None; }
            let base = levels.db(song, 1)? + (20.0 * gains((t + STEP) as f64).1.log10()) as f32;
            let held = ((until - t) as f32 / back as f32).min(1.0);
            db = db.min((PRESENT_OVER_DB - LIFT_CREST_DB - base) / held);
        }
    }
    if db < ride.db { return None; }
    q.fader_ride = Some(FaderRide { window: Window { start_ms: q.duration_ms, end_ms: until }, db, ..ride });
    q.takeover_ms = takeover(&q, a, b);
    q.reason += ", quiet figure under the last line";
    Some(q)
}

/// Sparse plucks cannot carry the bottom end on their own. Keep the
/// bass until the last phrase and release the lift into a quiet verse.
fn carry_quiet_verse(m: &mut TransitionPlan, b: &TrackAnalysis, end: i64, beat: i64, intro: f32, drums: f32) -> bool {
    let Some(swap) = m.bass_swap else { return false };
    let at = end - 10 * beat;
    // The decks stay on their original clocks. Only move the
    // crossover where there is no competing low beat.
    if at < swap.at_ms + swap.len_ms || drums > b.lufs - 12.0 { return false; }
    let Some(ride) = quiet_lift(m, b, intro, end) else { return false };
    m.bass_swap = Some(BassSwap { at_ms: at, len_ms: 3 * beat, ..swap });
    m.fader_ride = Some(ride);
    true
}

/// Check the whole release, including the first few lines. A loud
/// chorus or a single sharp attack can use up the headroom.
fn quiet_lift(m: &TransitionPlan, b: &TrackAnalysis, intro: f32, end: i64) -> Option<FaderRide> {
    let ride = m.fader_ride.filter(|r| r.db > 0.0 && !r.outgoing)?;
    let levels = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let verse = b.vocal_start_ms;
    let back = 16_000;
    let through = (m.in_start_ms + m.in_song_ms((end + back) as f64).ceil() as i64).max(verse + back);
    let quiet = (verse..through).step_by(STEP as usize).all(|t| levels.db(t, 5).is_some_and(|db| db < b.lufs - LIFT_FREE_DB));
    if !quiet { return None; }
    let peak = (m.in_start_ms..through).step_by(STEP as usize).filter_map(|t| levels.db(t, 1)).fold(f32::NEG_INFINITY, f32::max);
    let db = (ride.db + b.lufs - intro).min(7.5).min(-LIFT_CREST_DB - peak - m.in_gain_db.max(0.0));
    let window = Window { start_ms: end, end_ms: end + back };
    (db >= ride.db).then_some(FaderRide { window, db, ..ride })
}

/// When a quiet picked figure follows a loud ending, keep the old
/// bass underneath it. Leave a bar of the figure on its own if the
/// last note is still fading where the first word would land.
fn quiet_figure(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, intro: f32, drums: f32, max_change: f64) -> Option<TransitionPlan> {
    use crate::types::{BandMove, Tail};
    let swap = m.bass_swap?;
    let first = b.vocal_start_ms - m.in_start_ms;
    if first < 8_000 || b.lufs <= -60.0 || a.lufs - b.lufs < 8.0 || intro > b.lufs - 4.0 || drums > b.lufs - 12.0
        || m.out_glide.is_some() || m.highs_in.is_some() || m.noise.is_some() || m.high_pass.is_some()
        || !(70.0..=180.0).contains(&b.intro_bpm) || super::bar_beats(b) != 4 {
        return None;
    }
    let bar = 240_000.0 / b.intro_bpm;
    let beat = (bar / (4.0 * m.tempo_ratio)).round() as i64;
    let line = m.wall_of_in_song(first as f64).round() as i64;
    let last = m.wall_of_out_song((a.vocal_end_ms - m.out_start_ms) as f64).round() as i64;
    let buried = m.in_fade_start_ms > line + beat;
    let fading = last > m.out_fade_start_ms + beat && line.abs_diff(last) < (2 * beat) as u64 && swap.at_ms < last - 8 * beat;
    if !buried && !fading {
        // The last drums can mask a quiet singer even with the
        // fader open. Leave two bars of overlap after the first
        // word. Keep the existing bass exchange on its beat.
        let bars = ((m.in_song_ms(m.out_fade_end_ms as f64) - first as f64) / bar).round() - 2.0;
        let fade = m.in_fade_end_ms - m.in_fade_start_ms;
        if bars < 1.0 || m.in_delay_ms <= 0 || m.in_fade_start_ms != m.in_delay_ms
            || fade <= 0 || fade > 4 * beat + STEP || last > m.out_fade_start_ms { return None; }
        let delay = m.wall_of_in_song(bars * bar).round() as i64;
        if delay + fade > swap.at_ms { return None; }
        let mut q = m.clone();
        if !verse::place_pickup(&mut q, a, b, swap.at_ms, delay, fade, max_change) { return None; }
        let at = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64).round() as i64;
        q.fader_ride = Some(quiet_lift(&q, b, intro, at + 4 * beat)?);
        q.reason.push_str(", two bars under a quiet first line");
        q.takeover_ms = takeover(&q, a, b);
        return Some(q);
    }

    // When the fader was closed well into the verse, move just enough
    // bars to have the singer come in on the exchange itself.
    let bars = if buried { ((m.in_song_ms(m.in_fade_start_ms as f64) - first as f64) / bar).round().max(1.0) } else { 1.0 };
    let delay = m.wall_of_in_song(bars * bar).round() as i64;
    let mut q = m.clone();
    q.in_delay_ms = delay;
    let hit = if buried { q.wall_of_in_song(first as f64).round() as i64 } else { last };
    if hit < last - beat || hit < 18 * beat || hit + beat > m.out_heard_until_ms() as i64 || delay >= hit - 10 * beat { return None; }
    q.fader_ride = Some(quiet_lift(m, b, intro, hit)?);
    let band = |db| Some(BandMove { window: Window { start_ms: hit - 18 * beat, end_ms: hit - beat }, db });
    q.in_fade_start_ms = if buried { hit - 16 * beat } else { delay };
    q.in_fade_end_ms = if buried { hit - 8 * beat } else { delay + 4 * beat };
    if q.in_fade_start_ms < delay || q.in_fade_end_ms > hit - 4 * beat { return None; }
    q.out_fade_start_ms = hit - if buried { 12 } else { 7 } * beat;
    q.out_fade_end_ms = if buried { hit + beat } else { hit };
    q.out_tail = Some(Tail { end_ms: (m.out_heard_until_ms() as i64).min(q.out_fade_end_ms + 5 * beat), db: -8.0 });
    q.out_eq = Some(DeckEq { low: None, mid: band(-2.0), high: band(-6.0) });
    let end = if buried { hit } else { hit - 2 * beat };
    q.bass_swap = Some(BassSwap { at_ms: end - 4 * beat, len_ms: 4 * beat, ..swap });
    q.low_pass = None;
    if !buried {
        q.reverb = Some(Reverb {
            send: Window { start_ms: hit - 6 * beat, end_ms: hit }, decay_s: 3.8, wet_db: -4.0, low_cut_hz: 370.0,
            freeze_ms: beat.min(600), fill_break: false, phrase_db: None, landing_db: None,
        });
    }
    let beats = super::warp::Kept::of(a, b);
    let anchor = verse::pickup_anchor(&q, &beats, end, delay)?;
    q.in_delay_ms = verse::NUDGES_MS.into_iter().map(|offset| delay + offset).find(|&start| {
        if start > q.in_fade_start_ms { return false; }
        q.in_delay_ms = start;
        super::warp::entrance_holds(&q, &beats, anchor)
    })?;
    q.reason.push_str(", a sparse pickup under the last phrase");
    q.takeover_ms = takeover(&q, a, b);
    Some(q)
}

/// A sung opening without drums can wait as a whole. Bring its first line in on the handoff instead of playing
/// straight through the line behind a closed fader. Only move by whole bars and leave a drop or a loop where it was.
pub(super) fn answer(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beats: &super::warp::Kept) -> Option<TransitionPlan> {
    let swap = m.bass_swap?.at_ms;
    let cue = m.in_start_ms as f64;
    let first = (b.vocal_start_ms - m.in_start_ms) as f64;
    if first < super::MIN_FADE_MS as f64 || b.vocal_end_ms <= b.vocal_start_ms || m.opening.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some() || m.roll.is_some() || m.in_key.is_some()
    {
        return None;
    }
    let mut q = m.clone();
    super::hold_tempo(&mut q);
    let bar = super::bar_ms(b);
    let by = ((q.in_song_ms(swap as f64) - first) / bar).round() * bar;
    let delay = q.wall_of_in_song(by).round() as i64;
    if delay < m.in_heard_ms() + LATER_LEAST_MS || delay >= swap || m.bend.is_some_and(|bend| delay > bend.start_ms) {
        return None;
    }
    let end = cue + q.in_song_ms(q.out_fade_end_ms as f64);
    if b.drop_ms > 0 && (cue..end).contains(&(b.drop_ms as f64)) {
        return None;
    }
    // A kick in the last bar can disappear in the average over the whole opening.
    let mut t = cue;
    while t < end {
        if !super::moves::no_drums(b, t, (t + bar).min(end)) {
            return None;
        }
        t += bar;
    }
    q.in_delay_ms = delay;
    let at = q.wall_of_in_song(first).round() as i64;
    let beat = super::bar_ms(a) / super::bar_beats(a) as f64;
    // A passing syllable is no entrance. Where the old beat continues, the new pairing must still hold.
    if at.min(swap) - delay < super::MIN_FADE_MS || at.abs_diff(swap) > beat.round() as u64
        || sings_after(a, q.out_start_ms as f64 + q.out_heard_ms(at as f64))
        || !(0..3).all(|i| super::moves::next_leads(&q, b, (at + i * 2 * STEP) as f64))
    {
        return None;
    }
    (q.in_fade_start_ms, q.in_fade_end_ms) = (delay, at.min(swap));
    q.vocal_duck = None;
    if beats.out.last().is_some_and(|x| (x.at_ms - q.out_start_ms) as f64 > q.out_heard_ms(delay as f64)) {
        super::warp::check(&q, beats, swap as f64).ok()?;
    }
    Some(q)
}

/// The new song let in only `bars` bars before it takes over. Seconds of its singing that are not heard for it; None where it
/// comes in no sooner than that anyway.
pub(super) fn enter_later(m: &mut TransitionPlan, b: &TrackAnalysis, bars: f64) -> Option<f64> {
    let swap = m.bass_swap.filter(|_| m.kind.beat_matched() && m.opening.is_none())?;
    let lands = m.in_song_ms((swap.at_ms + swap.len_ms) as f64);
    let enters = m.in_heard_ms();
    let at = m.wall_of_in_song(lands - bars * super::bar_ms(b)).round() as i64;
    // Rounding a bar against the swap can leave a one-millisecond fade.
    if at < enters + LATER_LEAST_MS || swap.at_ms - at < super::MIN_FADE_MS {
        return None;
    }
    let sung = (enters..at).step_by(STEP as usize).filter(|&t| super::moves::next_leads(m, b, t as f64)).count();
    let rise = (m.in_fade_end_ms - enters).clamp(0, swap.at_ms - at);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (at, at + rise);
    Some(sung as f64 * STEP as f64 / 1000.0)
}

/// Coming in this much later is another entrance, ms.
const LATER_LEAST_MS: i64 = 1_000;

/// A late entrance can hide the rest of a line. The quiet first third
/// of the rise costs words. For an exposed opening, also count the time
/// the faders and mid cut keep the singer 6 dB below the old backing.
pub(super) fn under_fader(m: &TransitionPlan, b: &TrackAnalysis, late: bool) -> f64 {
    let exposed = m.in_loop.is_none() && super::moves::opens_on_voice(b);
    if !late && !exposed {
        return 0.0;
    }
    let from = m.held_back.filter(|h| h.part == Part::Voice).map_or(m.in_heard_ms(), |h| h.at_ms);
    let quiet = m.in_fade_start_ms + (m.in_fade_end_ms - m.in_fade_start_ms) / 3;
    let release = m.vocal_duck.map_or(0, |d| d.until_ms - d.release_ms);
    let to = if exposed { m.in_fade_end_ms.max(release) } else { quiet };
    let level = m.vocal_duck.map_or(1.0, |d| 10f64.powf(f64::from(d.db) / 20.0));
    let gains = fader_gains(m, 0.0, 0.0);
    let sung = (from + STEP / 2..to).step_by(STEP as usize).filter(|&t| {
        let (old, new) = gains(t as f64);
        let voice = if t < release { new * level } else { new };
        (t < quiet || voice < 0.5 * old) && super::moves::next_leads(m, b, t as f64)
    });
    sung.count() as f64 * STEP as f64 / 1000.0
}

/// How near two voices are to clash, dB.
const CLASH_NEAR_DB: f64 = 8.0;

/// Seconds two leads sing about as loud as each other in `m`.
pub(super) fn voices_clash(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let heard = heard(m, a, b, m.duration_ms);
    let near = |t: &i64| heard.as_ref().and_then(|h| h.get((t / STEP) as usize)).is_none_or(|x| (x.1 - x.2).abs() < CLASH_NEAR_DB);
    sing_together(m, a, b).filter(near).count() as f64 * STEP as f64 / 1000.0
}

/// How long both songs are heard side by side in `m`, seconds: a second counts whole while they are within
/// [`SIDE_BY_SIDE_DB`] of each other and not at all from [`HIDDEN_DB`] on. None without levels.
pub(super) fn together(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
    Some(side_by_side(&heard(m, a, b, m.duration_ms)?, a, b))
}

/// [`together`] of a mix [`heard`] to its end.
fn side_by_side(heard: &[(i64, f64, f64)], a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    // Over about a beat and a half: a kick between two notes hides nobody.
    let power = |db: f64| 10f64.powf(db / 10.0);
    let near = |i: usize| {
        let around = &heard[i.saturating_sub(2)..(i + 3).min(heard.len())];
        let (old, new) = around.iter().fold((0.0, 0.0), |(x, y), &(_, o, n)| (x + power(o), y + power(n)));
        let apart = (10.0 * (old / new).log10()).abs();
        let there = 10.0 * (old.min(new) / around.len() as f64).log10() >= f64::from(a.lufs.min(b.lufs)) - SILENT_DB;
        if there { ((HIDDEN_DB - apart) / (HIDDEN_DB - SIDE_BY_SIDE_DB)).clamp(0.0, 1.0) } else { 0.0 }
    };
    (0..heard.len()).map(near).sum::<f64>() * STEP as f64 / 1000.0
}

/// The most of an opening its bass is taken for.
const BASS_GONE: f64 = 0.8;
/// About how much of a song without its bass is in the band a voice is turned down in.
const VOICE_SHARE: f64 = 0.8;
const SIDE_BY_SIDE_DB: f64 = 6.0;
const HIDDEN_DB: f64 = 12.0;
/// This far under its loudness a song is not heard, whatever the other one does.
const SILENT_DB: f64 = 22.0;

/// Under a song at full level an opening without its bass is a hum, and the mix is heard as a cut where the two change
/// places. A DJ turns it up until it is there, and back down as its own body comes in with the swap, or after it for as
/// long as it stays quiet.
pub(super) fn present(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let up = m.in_fade_end_ms.max(m.in_heard_ms());
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms + s.len_ms);
    if !m.kind.beat_matched() || m.opening.is_some() || swap - up < PRESENT_MIN_MS || m.fader_ride.is_some_and(|r| r.outgoing) {
        return;
    }
    let crowd_s = super::moves::lead_overlap(m, a, b);
    let before = m.fader_ride.take();
    let beat = (super::bar_ms(b) / f64::from(b.beats_per_bar.max(1)) / m.tempo_ratio) as i64;
    // Held up to the swap: let go any sooner, the new song sinks just before it takes over. A band that comes in there at
    // full level hides the fader going back within a beat; one that stays quiet is let down after it, slowly.
    let song = m.in_start_ms + m.in_song_ms(swap as f64) as i64;
    let lands = b.head.as_ref().and_then(|h| Levels { start: 0, data: &h.levels }.db(song, 10)).is_none_or(|db| db >= b.lufs - LIFT_FREE_DB);
    let (from, end) = if lands { (swap - beat, swap) } else { (swap, before.filter(|r| r.db > 0.0).map_or(m.duration_ms, |r| r.window.end_ms).max(swap + PRESENT_BACK_MS)) };
    let Some(heard) = heard(m, a, b, end) else {
        m.fader_ride = before;
        return;
    };
    let power = |db: f64| 10f64.powf(db / 10.0);
    let (old, new) = heard.iter().filter(|x| (up..swap).contains(&x.0)).fold((0.0, 0.0), |(x, y), &(_, o, n)| (x + power(o), y + power(n)));
    let window = Window { start_ms: from, end_ms: end };
    let held = |t: i64| 1.0 - ((t - window.start_ms) as f64 / (window.end_ms - window.start_ms).max(1) as f64).clamp(0.0, 1.0);
    // As far as its peaks have room all the way.
    let room = heard.iter().filter(|x| held(x.0) > 0.05).map(|&(t, _, n)| (f64::from(-LIFT_CREST_DB + PRESENT_OVER_DB) - n) / held(t)).fold(f64::INFINITY, f64::min);
    // Two singers at one level are a crowd.
    let crowd = (crowd_s * 1000.0 / (swap - up) as f64).min(1.0);
    let under = PRESENT_UNDER_DB + crowd * (PRESENT_CROWD_DB - PRESENT_UNDER_DB);
    // A build climbs: no second of it over the old song, however quiet it began.
    let n = heard.iter().filter(|x| (up..swap).contains(&x.0)).count().max(1) as f64;
    let loudest = heard.windows(5).filter(|w| w[0].0 >= up && w[4].0 < window.start_ms).map(|w| w.iter().map(|x| power(x.2)).sum::<f64>() / 5.0).fold(1e-9, f64::max);
    let climbs = 10.0 * (old / n / loudest).log10();
    // Nor its voices and instruments over the old one's: that is what is heard as too loud, whatever the bass makes of
    // the whole.
    let (mut body_old, mut body_new) = (0.0, 0.0);
    for t in (up..swap).step_by(STEP as usize) {
        let (x, y) = (m.out_start_ms + m.out_heard_ms(t as f64) as i64, m.in_start_ms + m.in_sample_ms(t as f64) as i64);
        let head = b.head.as_ref().and_then(|h| Levels { start: 0, data: &h.levels }.power(y));
        body_old += Levels::outro(a).and_then(|l| l.power(x)).unwrap_or(0.0) * (1.0 - out_bass(a, x));
        body_new += head.unwrap_or(0.0) * (1.0 - bass_fraction(b, y).unwrap_or(0.5).min(BASS_GONE));
    }
    let over = 10.0 * (body_old.max(1e-9) / body_new.max(1e-9)).log10();
    let short = 10.0 * (old / new.max(1e-9)).log10() - under;
    // And no further than what it goes back by at the landing is hidden by what comes in there.
    let db = short.min(climbs).min(over).min(room).min(TURNED_UP_DB) as f32;
    m.fader_ride = if db >= 1.0 && before.is_none_or(|r| db > r.db) { Some(FaderRide { outgoing: false, approach: None, window, db }) } else { before };
    // The rest of the room the old song makes: its mids and highs come down while the new one's come up, its bass stays
    // until it changes hands. Less while it sings, and never so far that the mix sinks.
    let missing = short - m.fader_ride.filter(|r| r.db > 0.0).map_or(0.0, |r| f64::from(r.db));
    if missing < 1.0 || m.out_eq.is_some() {
        return;
    }
    let sung = super::sings_after(a, m.out_start_ms as f64 + m.out_heard_ms(up as f64));
    let window = Window { start_ms: m.in_heard_ms(), end_ms: up + (swap - up) / 2 };
    // It stays down once the new one has taken over, where that is the louder one: as far, then, as keeps the two side by
    // side for longest.
    let mut best = (together(m, a, b).unwrap_or(0.0), None);
    for db in LET_DOWN_DB.into_iter().take_while(|db| f64::from(-db) <= missing.min(if sung { LET_DOWN_SUNG_DB } else { MIX_SINKS_DB })) {
        let band = Some(crate::types::BandMove { window, db });
        m.out_eq = Some(DeckEq { mid: band, high: band, ..DeckEq::default() });
        let side = together(m, a, b).unwrap_or(0.0);
        if side > best.0 + LET_DOWN_WORTH_S {
            best = (side, m.out_eq);
        }
    }
    m.out_eq = best.1;
}

/// The next song comes in from under the old one and only surfaces as it takes over: its fader opens over the first part of
/// the run-up, it is held down for as long as its middle or its highs would stick out of the old song's, and so are its
/// highs alone, as a DJ keeps the hats of a new record down until it lands. A brass section over a quiet ending is "too
/// loud" within a second of its entry, long before it is the louder song.
pub(super) fn come_under(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let enters = m.in_heard_ms();
    let swap = m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms);
    let run = swap - enters;
    if !m.kind.beat_matched() || m.opening.is_some() || run < UNDER_LEAST_MS || m.fader_ride.is_some_and(|r| r.outgoing) {
        return;
    }
    m.in_fade_end_ms = m.in_fade_end_ms.max(enters + (run * 3 / 4).min(UNDER_RISE_MS));
    let Some(mids) = RunUp::of(m, a, b, false) else { return };
    if let Some(r) = m.fader_ride.as_mut().filter(|r| r.db > 0.0) {
        r.db = r.db.min(TURNED_UP_DB as f32);
    }
    // Less of what it was turned up by, then down, and up again later.
    while !mids.fits(m) {
        match m.fader_ride.as_mut() {
            Some(r) if r.db > 1.0 => r.db -= 1.0,
            Some(r) if r.db > 0.0 => m.fader_ride = None,
            Some(r) if r.db <= UNDER_MOST_DB => {
                r.window.start_ms = r.window.start_ms.max(swap - (run / 4).min(UNDER_LAND_MS));
                break;
            }
            Some(r) => r.db -= 1.0,
            None => m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: enters + run / 2, end_ms: swap }, db: -1.0 }),
        }
    }
    let open = m.highs_in.is_none_or(|h| h.db == 0.0);
    if let Some(highs) = open.then(|| RunUp::of(m, a, b, true)).flatten() {
        let mut db = 0.0;
        while db > HIGHS_MOST_DB && !highs.fits(m) {
            db -= 2.0;
            m.highs_in = Some(HighsIn { at_ms: swap - (run / 4).min(UNDER_LAND_MS), len_ms: (run / 4).min(UNDER_LAND_MS), db, hz: HIGHS_HZ });
        }
    }
    verse_over_beat(m, a, b);
}

/// The previous lead may finish during the run-up. Before lifting a
/// duck, check the bars centered under the new line. A shout in the
/// final bar before the drop needn't bury the rest of the verse.
fn room_for_verse(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, first: f64, until: f64) -> bool {
    let old = |t| m.out_start_ms as f64 + m.out_heard_ms(t);
    if !m.out_sung(first) {
        return true;
    }
    if sings_after(a, old(first)) {
        return false;
    }
    if m.vocal_duck.is_none() && a.vocal_end_ms <= m.out_start_ms {
        return true;
    }
    if a.vocal_end_ms == 0 || m.out_loop.is_some() || !super::moves::opens_on_voice(b) {
        return false;
    }
    let under = old(first)..old(until);
    let half = 0.5 * super::bar_ms(a);
    let bars = a.outro_bars.iter().filter(|x| under.contains(&(x.start_ms as f64 + half)));
    bars.map(|x| x.voice).reduce(f32::max).is_some_and(|v| v < 0.1)
}

/// Bring a verse over a beat up front, even if a long rise or a cut
/// to the highs would suit the rest of the opening.
fn verse_over_beat(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap else { return };
    let Some(tail) = a.tail.as_ref() else { return };
    let at = swap.at_ms + swap.len_ms;
    let bar = super::bar_ms(b) / m.tempo_ratio;
    let down = m.fader_ride.is_some_and(|r| !r.outgoing && r.db < -3.0);
    if m.held_back.is_some() || m.in_loop.is_some() || !down && m.vocal_duck.is_none() && m.highs_in.is_none()
        || b.head.as_ref().is_none_or(|h| h.parts.is_empty())
    {
        return;
    }
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64);
    let from = m.in_heard_ms();
    if b.vocal_end_ms > b.vocal_start_ms && (from as f64..from as f64 + bar).contains(&first)
        && at as f64 - first >= 3.0 * bar && room_for_verse(m, a, b, first, at as f64 - bar)
        && super::moves::no_drums(b, m.in_start_ms as f64, b.vocal_start_ms as f64 + super::bar_ms(b))
        && super::moves::next_leads(m, b, first + STEP as f64)
    {
        m.in_fade_end_ms = m.in_fade_end_ms.min((first.round() as i64).max(from + super::MIN_FADE_MS));
        m.vocal_duck = None;
        m.highs_in = None;
        if a.vocal_end_ms > m.out_start_ms && m.out_eq.is_none() {
            let window = Window { start_ms: from, end_ms: (m.in_fade_end_ms + bar as i64 / 2).min(at) };
            let band = |db| Some(crate::types::BandMove { window, db });
            m.out_eq = Some(DeckEq { mid: band(-3.0), high: band(-1.0), ..DeckEq::default() });
        }
        if let Some(ride) = &mut m.fader_ride {
            ride.db = ride.db.max(-3.0);
        }
        return;
    }
    if !down || m.out_tail.is_some() || m.out_loop.is_some() || ((at - m.in_fade_end_ms) as f64) < 3.0 * bar {
        return;
    }
    let data = tail.part(super::ear::BAND);
    let start = (a.duration_ms - data.len() as i64 * STEP).max(0);
    let band = Levels { start, data };
    let voice = Levels { start, data: tail.part(super::ear::VOICE) };
    let drums = Levels { start, data: tail.part(super::ear::DRUMS) };
    let mut alone = 0;
    for t in (m.in_fade_end_ms..at - bar as i64).step_by(STEP as usize) {
        let x = m.out_start_ms + m.out_heard_ms(t as f64) as i64;
        if voice.db(x, 1).is_none_or(|v| v >= a.lufs - SUNK_DB) {
            return;
        }
        if super::moves::next_leads(m, b, t as f64)
            && band.db(x, 1).is_some_and(|db| db < a.lufs - SUNK_DB)
            && drums.db(x, 1).is_some_and(|db| db >= a.lufs - SUNK_DB)
        {
            alone += STEP;
        }
    }
    if (alone as f64) < 2.0 * bar {
        return;
    }
    if m.vocal_duck.is_some() {
        let beat = (bar / super::bar_beats(b) as f64).round() as i64;
        if m.out_fade_end_ms > at + beat {
            return;
        }
        m.out_fade_start_ms = m.out_fade_start_ms.min(at - 2 * beat);
        m.out_fade_end_ms = m.out_fade_end_ms.min(at);
        m.vocal_duck = None;
    }
    if let Some(ride) = &mut m.fader_ride {
        ride.db = -3.0;
    }
}

/// How the next song comes in, until the bass changes hands, in the middle or the highs.
struct Entry {
    /// Nowhere for long nearer to the old song than it should be by then.
    under: bool,
    /// How much louder both songs together are than the old one was before.
    rises_db: f64,
}

/// The fader and the shelf can move many times while the cues and
/// tempo curves stay fixed. Locate the music under them just once.
struct RunUp {
    enters: i64,
    run: i64,
    high: bool,
    usual: f64,
    levels: Vec<(f64, f64)>,
}

impl RunUp {
    fn of(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, high: bool) -> Option<Self> {
        let (tail, head) = (a.tail.as_ref()?, b.head.as_ref()?);
        let (old, new) = if high { (&tail.highs, &head.highs) } else { (&tail.mids, &head.mids) };
        let (enters, swap) = (m.in_heard_ms(), m.bass_swap.map_or(m.out_fade_start_ms, |s| s.at_ms));
        let run = swap - enters;
        if old.is_empty() || new.is_empty() || !(UNDER_LEAST_MS..=Edge::LEVELS as i64 * STEP).contains(&run) {
            return None;
        }
        let old = Levels { start: (a.duration_ms - old.len() as i64 * STEP).max(0), data: old };
        let new = Levels { start: 0, data: new };
        let clocks = m.clocks();
        let song = |t: i64| m.out_start_ms + clocks.out_heard_ms(t as f64) as i64;
        let start = song(enters);
        let mut before = [0.0; (UNDER_BEFORE_MS / STEP) as usize];
        let mut n = 0;
        for i in 0..UNDER_BEFORE_MS / STEP {
            if let Some(power) = old.power(start - i * STEP) {
                before[n] = power;
                n += 1;
            }
        }
        if n == 0 {
            return None;
        }
        let usual = before[..n].select_nth_unstable_by(n * 3 / 5, f64::total_cmp).1.max(1e-9);
        let levels = (enters..swap).step_by(STEP as usize).map(|t| {
            let incoming = m.in_start_ms + clocks.in_sample_ms(t as f64) as i64;
            (old.power(song(t)).unwrap_or(0.0), new.power(incoming).unwrap_or(0.0))
        }).collect();
        Some(Self { enters, run, high, usual, levels })
    }

    fn fits(&self, m: &TransitionPlan) -> bool {
        let e = self.hear(m);
        e.under && e.rises_db <= UNDER_RISES_DB
    }

    fn hear(&self, m: &TransitionPlan) -> Entry {
        let n = self.levels.len();
        let gains = deck_gains(m);
        let held = m.highs_in.filter(|_| self.high).map_or(1.0, |h| power_of(h.db));
        let mut row = [(0.0, 0.0); Edge::LEVELS];
        for (i, &(old, new)) in self.levels.iter().enumerate() {
            let t = self.enters + i as i64 * STEP;
            let (x, y) = gains(t as f64);
            let shelf = m.highs_in.map_or(1.0, |h| held + (1.0 - held) * ((t - h.at_ms) as f64 / h.len_ms.max(1) as f64).clamp(0.0, 1.0));
            row[i] = (old * x * x, new * y * y * shelf);
        }
        // Between two hits of the old song there is no room to be heard in.
        let floor = self.usual * power_of(-UNDER_GAP_DB);
        let (mut alone, mut both) = ([0.0; Edge::LEVELS], [0.0; Edge::LEVELS]);
        let mut over = 0;
        for i in 0..n {
            let near = &row[i.saturating_sub(2)..(i + 3).min(n)];
            let sum = near.iter().fold((0.0, 0.0), |s, v| (s.0 + v.0, s.1 + v.1));
            let (old, new) = (sum.0 / near.len() as f64, sum.1 / near.len() as f64);
            alone[i] = old;
            both[i] = new + old;
            // Low for the first seconds and level as it takes over.
            let at = (i as i64 * STEP) as f64;
            let come = (at / UNDER_RISE_MS as f64).min(1.0);
            let land = ((at - self.run as f64 + UNDER_LAND_MS as f64) / UNDER_LAND_MS as f64).max(0.0);
            let most = (UNDER_DB.0 + (UNDER_DB.1 - UNDER_DB.0) * come).max(UNDER_DB.1 * (1.0 - land));
            if 10.0 * ((new + 1e-9) / old.max(floor)).log10() > most {
                over += 1;
            }
        }
        // What the old song does by itself is not the next one's fault.
        let loud = |v: &mut [f64]| *v[..n].select_nth_unstable_by(n * 4 / 5, f64::total_cmp).1;
        Entry { under: over * 10 <= n, rises_db: 10.0 * (loud(&mut both) / self.usual.max(loud(&mut alone))).log10() }
    }
}

/// How much louder the mix gets than the old song was, before the new one takes over, past what goes unnoticed, dB.
pub(super) fn rises_db(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    [false, true].into_iter().filter_map(|high| RunUp::of(m, a, b, high)).map(|band| band.hear(m).rises_db - UNDER_RISES_DB).fold(0.0, f64::max)
}

/// The run-up this is worth, how long the fader takes at most, and the last stretch in which the next song comes level, ms;
/// where it may be against the old one as it comes in and once it is there, how quiet the old one may be in between, and
/// the most it is held down, dB.
const UNDER_LEAST_MS: i64 = 4_000;
const UNDER_RISE_MS: i64 = 6_000;
const UNDER_LAND_MS: i64 = 3_000;
const UNDER_DB: (f64, f64) = (-12.0, -4.0);
const UNDER_GAP_DB: f32 = 12.0;
const UNDER_MOST_DB: f32 = -9.0;
/// How much louder than the old song by itself, over the seconds before the next one is heard, both may be before the new
/// one takes over, dB. The one measure that all ratings by ear agree on, in the highs: +3.3 dB in the bad mixes, +1.5 in
/// the passable ones, +1.2 in the good ones and +0.1 in the best.
const UNDER_RISES_DB: f64 = 1.0;
const UNDER_BEFORE_MS: i64 = 8_000;
/// The most the next song's highs are held down for that, dB, and from where, Hz.
const HIGHS_MOST_DB: f32 = -10.0;
const HIGHS_HZ: f32 = 2_500.0;

/// How far under the old song the new one is to be before the swap, and under one still singing while it sings itself,
/// what of its peaks the mixer's guard may take, dB, how
/// long a run-up is worth it and the least the gain takes back after the swap, ms.
const PRESENT_UNDER_DB: f64 = 5.0;
const PRESENT_CROWD_DB: f64 = 6.0;
const PRESENT_OVER_DB: f32 = 3.0;
/// The most it is turned up, dB: further, a flute that plays on after the landing is heard sinking there.
const TURNED_UP_DB: f64 = 4.0;
/// Over how much of the old song before the mix its level is taken, ms.
const LANDED_MS: i64 = 8_000;
/// How far the old song's mids and highs may be let down for the new one, dB, at most, while it sings at most, and for how
/// many seconds more side by side.
const LET_DOWN_DB: [f32; 4] = [-1.5, -3.0, -4.5, -6.0];
const MIX_SINKS_DB: f64 = 6.0;
const LET_DOWN_SUNG_DB: f64 = 3.0;
const LET_DOWN_WORTH_S: f64 = 0.4;
/// Seconds two singers may be heard over each other before one gives way.
const CROWD_S: f64 = 1.0;
const PRESENT_MIN_MS: i64 = 1_000;
const PRESENT_BACK_MS: i64 = 3_000;

/// The most a quiet opening alone is turned up, dB, and a DJ's share of what is missing and most.
const LIFT_DB: f32 = 5.0;
const DJ_LIFT: (f32, f32) = (0.6, 5.0);
/// What an opening may be under the last song untouched, dB, and the share of the rest made up for.
const LIFT_FREE_DB: f32 = 3.0;
const LIFT_SHARE: f32 = 0.6;
/// How far a song's peaks stand over the level of 200 ms of it, dB, and how slowly the gain goes back.
const LIFT_CREST_DB: f32 = 11.0;
const LIFT_MS_PER_DB: f32 = 1_800.0;

/// How far under the song a recorded fade-out carries its words before they stop holding up the next song, dB.
pub(super) const SUNK_DB: f32 = 12.0;

/// Where a faint opening has risen to within [`SUNK_DB`] of the song, ms: until there what it sings is no second voice
/// over an ending at full level. None without levels.
pub(super) fn rises_at(b: &TrackAnalysis) -> Option<i64> {
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let floor = b.lufs - SUNK_DB;
    let mut from = (b.silence_start_ms.max(0)..head.data.len() as i64 * STEP).step_by(STEP as usize);
    // A second of it, not a single hit.
    let near = from.find(|&t| head.db(t, 5).is_some_and(|db| db >= floor))?;
    (near..near + 5 * STEP).step_by(STEP as usize).find(|&t| head.db(t, 1).is_some_and(|db| db >= floor))
}

/// The same for a DJ, who leaves a song as it starts to fade: what it sings from there on is its chorus again.
const DJ_SUNK_DB: f32 = 4.0;
const DYING_MS: i64 = 7_000;
const DJ_CODA_MS: i64 = 40_000;
/// How much of what is left then a DJ has to mix over.
pub(super) const DJ_FADE_MS: i64 = 8_000;

/// The last moment a second of the song is within `under` dB of its loudness, ms.
pub(super) fn loud_to(a: &TrackAnalysis, under: f32) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let floor = a.lufs - under;
    let mut at = a.silence_end_ms;
    while tail.db(at - STEP, 5).is_none_or(|db| db < floor) {
        at -= STEP;
        if at < tail.start {
            return None;
        }
    }
    Some(at)
}

/// The longest coda with a voice in it a DJ goes over, and how far under its song it is.
const MURMUR_MS: i64 = 20_000;
const MURMUR_DB: f32 = 7.0;

/// Known words that go on for longer than this over a quiet coda are its last line, ms, not a note held from before.
const WORDS_MS: f64 = 3_000.0;

/// Losing the drums and bass can take the song down several dB while a
/// last line is still clear. Listen beyond the decay of the last hit.
fn exposed_line(a: &TrackAnalysis, at: i64) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let data = tail.part(super::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
    let end = a.vocal_end_ms.min(a.silence_end_ms);
    (at + 1_000..=end - 1_000).step_by(STEP as usize)
        .any(|t| voice.db(t, 1_000 / STEP).is_some_and(|db| db >= a.lufs - SUNK_DB))
}

/// A last word can come back up inside what looks like a continuous fade
/// over longer windows. Require both a timed line through it and a rise
/// sustained for three blocks. The line time alone can run into silence.
pub(super) fn returning_word(a: &TrackAnalysis) -> Option<i64> {
    let end = a.vocals.last()?.end_ms;
    let from = end - WORDS_MS as i64;
    if from <= a.vocal_end_ms || end > a.duration_ms { return None; }
    let tail = Levels::outro(a)?;
    let blocks = (1..=WORDS_MS as i64 / STEP).map(|i| from + i * STEP);
    let rises = blocks.clone().skip(2).any(|t| {
        let (Some(level), Some(was)) = (tail.db(t - 3 * STEP, 3), tail.db(t - 11 * STEP, 8)) else { return false };
        level > was + 6.0 && level > a.lufs - 10.0
            && super::moves::sings_over(a, a.tail.as_ref(), true, (t - 2 * STEP) as f64, super::moves::LEAD_UNDER_DB) == Some(true)
    });
    if !rises { return None; }
    blocks.rev().find(|&t| tail.db(t - STEP, 1).is_some_and(|db| db >= a.lufs - SUNK_DB))
}

/// Where a recorded fade-out stops holding up the next song, ms, in `style`, and where it is [`SUNK_DB`] down.
pub(super) fn fades_from(a: &TrackAnalysis, style: crate::types::MixStyle) -> Option<(i64, i64)> {
    let deep = sinks_at(a, SUNK_DB);
    let early = (style == crate::types::MixStyle::Dj).then(|| sinks_at(a, DJ_SUNK_DB).or_else(|| {
        // A last chord dying, too, and a quiet coda nobody sings in. Known words over them are heard.
        loud_to(a, DJ_SUNK_DB).map(|at| at.max(a.stop_ms)).filter(|&at| {
            let left = a.silence_end_ms - at;
            // Someone humming on over a band that has gone is heard under the next song, not waited for.
            let murmurs = || left <= MURMUR_MS && Levels::outro(a).and_then(|tail| tail.db(at, left / STEP)).is_some_and(|db| db <= a.lufs - MURMUR_DB);
            let words = a.vocals.iter().any(|v| v.start_ms >= at || (v.end_ms - at) as f64 > WORDS_MS)
                || a.vocals.is_empty() && exposed_line(a, at);
            !words && (left <= DYING_MS || left <= DJ_CODA_MS && !sings_after(a, at as f64) || murmurs())
        })
    })).flatten();
    let from = early.or(deep)?;
    Some((from, deep.unwrap_or(a.silence_end_ms).max(from)))
}

/// Where a recorded fade-out has sunk `under` dB under the song for good, ms. Every quarter of what is left is
/// quieter than the one before: a coda that drops and stays there is no fade, and its words are heard.
pub(super) fn sinks_at(a: &TrackAnalysis, under: f32) -> Option<i64> {
    let tail = Levels::outro(a)?;
    let at = loud_to(a, under)?;
    // Less than two seconds is a last chord ringing out.
    let quarter = (a.silence_end_ms - at) / 4;
    let level = |i: i64| tail.db(at + i * quarter, (quarter / STEP).max(1));
    let falls = |i: i64| Some(level(i + 1)? <= level(i)? - 2.0);
    (quarter >= 500 && (0..3).all(|i| falls(i) == Some(true))).then_some(at)
}

/// A final shout can be louder than the instrumental answering it.
/// Cross on the last line instead of dropping the voice to tail level
/// while the next song still has several quiet bars to play.
pub(super) fn over_quiet_intro(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let ride = m.fader_ride?;
    let swap = m.bass_swap?;
    let tail = m.out_tail?;
    if m.kind != TransitionKind::BeatMatched || m.out_unsung_from_ms.is_some() || m.held_back.is_some()
        || m.in_loop.is_some() || m.out_loop.is_some() || ride.outgoing || ride.db < 2.0 || ride.approach.is_some()
        || m.in_delay_ms != 0 || m.out_glide.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || tail.db > -8.0 || tail.end_ms < m.out_fade_end_ms + 3_000 || tail.end_ms > room.max_len
        || m.in_start_ms > b.silence_start_ms + 1_500 || b.intro_bpm <= 0.0 || b.intro_beats_per_bar != 4 {
        return None;
    }
    let out = m.out_start_ms as f64 + m.out_heard_ms(m.out_fade_end_ms as f64);
    let entry = m.in_start_ms + m.in_song_ms(m.out_fade_end_ms as f64).round() as i64;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let sung = |i: &i64| super::moves::sings_over(a, a.tail.as_ref(), true, out + (i * STEP) as f64, super::moves::LEAD_UNDER_DB) == Some(true);
    if (a.vocal_end_ms as f64) < out + 1_500.0 || head.db(entry - 1_000, 10)? > b.lufs - 8.0
        || (0..15).filter(sung).count() < 6 || !super::moves::no_drums(b, m.in_start_ms as f64, entry as f64) {
        return None;
    }

    // Only skip quiet instrumental bars. Keep the existing tempo curve
    // and check the new downbeat against the grid through the pickup.
    let bar = 240_000.0 / b.intro_bpm;
    let hand = swap.at_ms + swap.len_ms;
    let start = (hand - 350).max(m.out_fade_start_ms);
    if start + 1_500 > tail.end_ms { return None; }
    for bars in [4, 2] {
        let Some(grid) = b.intro_bars.get(..=bars) else { continue };
        if grid.iter().enumerate().any(|(i, x)| x.level_db > -SUNK_DB || (x.start_ms as f64 - m.in_start_ms as f64 - i as f64 * bar).abs() > 45.0) {
            continue;
        }
        let target = m.in_start_ms as f64 + bars as f64 * bar;
        let Some(hit) = b.intro_beats.iter().find(|x| x.downbeat && x.sure && (x.at_ms as f64 - target).abs() < 20.0) else { continue };
        let cue = hit.at_ms;
        let last = cue + m.in_song_ms(tail.end_ms as f64).ceil() as i64;
        if cue > b.silence_start_ms + super::MAX_SKIP_MS || last > room.in_dur || last > head.data.len() as i64 * STEP
            || sings_before(b, last as f64) || super::moves::first_lead(b).is_some_and(|t| t <= last) {
            continue;
        }
        let Some(level) = head.db(cue + m.in_song_ms(hand as f64).round() as i64, 8) else { continue };
        if !(b.lufs - SUNK_DB..=b.lufs - 2.0).contains(&level) { continue; }
        let mut q = m.clone();
        q.in_start_ms = cue;
        q.out_fade_start_ms = start;
        q.out_fade_end_ms = tail.end_ms;
        q.out_tail = None;
        if let Some(lp) = &mut q.low_pass {
            lp.start_ms = start;
            lp.end_ms = tail.end_ms;
        }
        let end_ms = ride.window.end_ms.min(tail.end_ms + bar.round() as i64);
        if end_ms <= ride.window.start_ms { continue; }
        q.fader_ride = Some(FaderRide { window: Window { end_ms, ..ride.window }, ..ride });
        q.reason.push_str(", last line over the rising intro");
        return Some(q);
    }
    None
}

/// Extend a fast handoff through a recorded fade only while the
/// singer is still clear and the incoming accompaniment can sit under it.
pub(super) fn recorded_release(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<i64> {
    if !matches!(m.kind, TransitionKind::FilterRide | TransitionKind::ReverbWash)
        || m.out_tail.is_some() || m.opening.is_some() || m.out_loop.is_some() || m.in_loop.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.tempo_ratio != 1.0 || m.in_key.is_some() || m.fader_ride?.outgoing || m.fader_ride?.db <= 0.0
        || a.gap_ms > 0 || a.stop_ms > 0 || m.out_fade_end_ms - m.out_fade_start_ms > 2_000
        || super::super::end_meter(a, a.outro_beats_per_bar) != super::super::end_meter(b, b.intro_beats_per_bar) {
        return None;
    }
    let at = m.out_start_ms + m.out_fade_end_ms;
    if a.vocal_end_ms < at + 2_000 || a.silence_end_ms < at + 4_000 { return None; }
    let tail = Levels::outro(a)?;
    let voice = a.tail.as_ref()?.part(super::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - voice.len() as i64 * STEP).max(0), data: voice };
    let entry = m.in_start_ms + m.out_fade_end_ms - m.in_delay_ms;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    if voice.db(at - 1_000, 10)? < a.lufs - SUNK_DB || voice.db(at + 1_000, 10)? < a.lufs - 18.0
        || tail.db(at, 10)? < tail.db(at + 4_000, 10)? + 6.0 || head.db(entry, 10)? > b.lufs - 6.0 {
        return None;
    }

    // Leave the last second of decay to the fader. Never wait through
    // a quiet coda or the entrance of a second voice or drum pattern.
    let last = (sinks_at(a, 22.0)? + 1_000).min(room.out_dur) - m.out_start_ms;
    let end = last.min(room.max_len);
    let next = m.in_start_ms + end - m.in_delay_ms;
    (end >= m.out_fade_end_ms + 3_000 && next <= room.in_dur && !sings_before(b, next as f64)
        && super::moves::no_drums(b, entry as f64, next as f64)
        && super::moves::first_lead(b).is_none_or(|t| t >= next - STEP)).then_some(end)
}

/// When the record itself fades beneath a long vocal tail, release the
/// incoming instrumental as the voice recedes. Holding the full cut
/// through the reverb would leave a hole followed by a sudden rise.
fn follow_recorded_fade(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, tail: &Levels, head: &Levels) {
    let Some(duck) = &mut m.vocal_duck else { return };
    if m.kind != TransitionKind::MixRampFade || m.in_delay_ms != 0 || m.opening.is_some()
        || !super::fading_vocal(a) || sings_before(b, (m.in_start_ms + m.duration_ms) as f64)
        || !b.vocals.is_empty() || m.in_fade_start_ms != 0 {
        return;
    }
    let end = a.mixramp_end_ms - m.out_start_ms;
    let bar = super::bar_ms(a).round().clamp(1000.0, 3000.0) as i64;
    if end < 2 * bar || end >= m.out_fade_start_ms || end > duck.until_ms || end > m.in_fade_end_ms {
        return;
    }
    let Some(first) = tail.db(m.out_start_ms, 5) else { return };
    let Some(last) = tail.db(a.mixramp_end_ms, 5) else { return };
    let Some(riff) = head.db(m.in_start_ms + bar, 5) else { return };
    if last > first - 10.0 || riff + m.in_gain_db < first - 6.0 {
        return;
    }
    duck.until_ms = end;
    duck.release_ms = end - 3 * bar / 4;
    duck.db = duck.db.max(-12.0);
    m.in_fade_end_ms = m.in_fade_end_ms.min(end + bar / 4);
    m.out_fade_start_ms = end - bar;
    m.low_pass = Some(super::low_pass(m.out_fade_start_ms, m.out_fade_end_ms, super::SWEEP_TO_HZ_SOFT));
    if let Some(swap) = &mut m.bass_swap {
        swap.len_ms = (3 * bar / 2).min(super::FADE_SWAP_MS.1);
        swap.at_ms = (end - 2 * bar).max(0).min(end - swap.len_ms);
    }
}

pub(super) fn support(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    if a.outro_bars.is_empty() || b.intro_bars.is_empty() {
        return;
    }
    let (Some(tail), Some(edge)) = (Levels::outro(a), &b.head) else { return };
    let head = Levels { start: 0, data: &edge.levels };
    let fixed = m.kind.beat_matched() || m.tempo_ratio != 1.0 || m.in_loop.is_some() || m.out_loop.is_some()
        || m.in_key.is_some() || m.brake.is_some() || m.echo.is_some()
        || m.out_glide.is_some() || m.bend.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty();
    if !fixed {
        follow_recorded_fade(m, a, b, &tail, &head);
    }
    let primed_lead = !fixed && lead::support(m, a, b, &head, &tail, room);
    if m.duration_ms < 500 {
        return;
    }
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let (Some(before), Some(after)) = (tail.db(m.out_start_ms - 2000, 10), head.db(end, 10)) else { return };
    let short = m.duration_ms < 1000;
    if short && (fixed || !catch_last_note(m, &tail, &head, before, room, a)) {
        return;
    }
    // A stop can be a rest before one last hit. If both recordings
    // go quiet together, start feeding the room before the rest.
    let pickup = matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade)
        && head.db(m.in_start_ms, 5).is_some_and(|db| db < before - 12.0)
        && head.db(m.in_start_ms + 2000, 5).is_some_and(|db| db > before - 12.0);
    if !fixed && m.opening.is_none() {
        hold_through_pickup(m, a, b, &head, before);
        // Keep a spoken count-in out of the last dry phrase. Rap and
        // speech can lack enough sustained pitch to mark a vocal.
        let wait = m.out_fade_end_ms;
        if m.kind == TransitionKind::ReverbWash && m.in_delay_ms == 0 && m.in_fade_start_ms == 0
            && (500..=2000).contains(&wait) && m.duration_ms + wait <= room.max_len
            && m.bass_swap.is_none() && m.vocal_duck.is_none() && m.mid_dip.is_none()
            && a.vocals.is_empty() && b.vocals.is_empty() && before > -30.0
            // A fader can still be open over silence. In that case the
            // count-in fills the rest and the send needs the earlier note.
            && tail.db(m.out_start_ms + wait - 600, 3).is_some_and(|db| db > before - 6.0)
            && sings_before(b, (m.in_start_ms + 1200) as f64) && count_in(&head, m.in_start_ms, before, true).is_some() {
            m.lengthen(m.duration_ms + wait);
            m.in_delay_ms = wait;
            m.in_fade_start_ms = wait;
            m.in_fade_end_ms += wait;
        }
    }
    let caught = !fixed && m.opening.is_none() && catch_answer(m, &tail, a, before, room);
    if caught {
        leave_answer_clear(m, &tail, b, before);
    }
    let primed = short || primed_lead || caught || (!fixed && (m.kind == TransitionKind::FilterRide || pickup) && prime(m, &tail, a, room));
    if !fixed && m.opening.is_none() {
        ease_entry(m, &tail, &head, a, b);
    }
    m.fader_ride = ease_rise(m, &head, &tail, before, b);
    // When both decks are nearly silent at first, keep the fader
    // moving through the entrance of the band.
    if !fixed && before < -30.0 && matches!(m.kind, TransitionKind::ReverbWash | TransitionKind::MixRampFade)
        && m.in_fade_start_ms == m.in_delay_ms && b.vocals.is_empty()
        && (a.vocals.is_empty() || !sings_after(a, m.out_start_ms as f64))
        && head.db(m.in_start_ms, 5).is_some_and(|db| db < -32.0) {
        if let Some(dt) = (1000..=3000).step_by(STEP as usize).find(|&dt| head.db(m.in_start_ms + dt, 3).is_some_and(|db| db > before + 15.0)) {
            m.in_fade_end_ms = m.in_fade_end_ms.max((m.in_delay_ms + 3 * dt + 2000).min(m.duration_ms));
            m.fade_curve = FadeCurve::SineSquared;
        }
    }
    settle(m, &head, &tail, before, b, room, fixed);
    if m.opening.is_none() {
        shape_opening(m, a, b, &tail, &head);
    }
    let end = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
    let after = head.db(end, 10).unwrap_or(after);
    let mut landing = after;
    // An earlier entrance has a different reference level. Use the
    // chord before the revised cue, not the silence it now covers.
    let mut db = if caught {
        tail.db(m.out_start_ms - 2000, 10).unwrap_or(before).min(after)
    } else if primed {
        before
    } else {
        before.min(after)
    };
    if db < crate::automix::loudness::SILENCE_DB as f32 {
        return;
    }
    // A brake and the filters on a build remove power even with both
    // faders open. A short wash has little time to catch a stop.
    let first = head.db(end, 3);
    let stop = first.is_some_and(|x| x < b.lufs - 14.0);
    let following = head.db(end + 400, 4);
    let silent = following.is_some_and(|x| x < -45.0);
    let soft_entry = before - after > 10.0;
    let low = head.db(end - 200, 4).unwrap_or(after);
    let drops = before - low > 10.0 && low < after - 3.0;
    let short_rest = following.is_some_and(|rest| rest < db - 7.0);
    let steep = before - after - m.in_gain_db.max(0.0) > 12.0;
    let shaped = (steep && (m.kind == TransitionKind::FilterRide || m.out_fade_end_ms - m.out_fade_start_ms < 1500))
        || drops || (short_rest && m.reverb.is_some()) || (m.in_high_pass.is_some() && after > before + 7.0)
        || (m.fader_ride.is_some() && (m.in_high_pass.is_some() || after - before > 10.0))
        || m.brake.is_some() || m.highs_in.is_some() || m.echo.is_some()
        || (m.reverb.is_some() && (before > after + 8.0 || m.duration_ms <= 1600));
    if !primed && !stop && !silent && !shaped && !has_rest(m, &tail, &head, db) {
        return;
    }
    // Hold the return into a nearby attack without shifting either cue.
    // Leave tempo locks, loops and deliberate stops alone.
    let closed = m.out_fade_start_ms >= 0 && m.out_fade_end_ms >= m.out_fade_start_ms && m.out_fade_end_ms <= m.duration_ms;
    if !fixed && closed {
        let old = m.duration_ms;
        let limit = room.max_len.min(old + room.in_dur - end);
        let short_tail = old - m.out_fade_end_ms < 1000;
        let pause = m.fader_ride.is_some() && head.db(end + STEP, 2).is_some_and(|rest| rest < db - 3.0 && rest < after - 8.0);
        if stop || silent || pause || head.db(end - 600, 3).is_some_and(|x| x < db - 3.0) {
            // A fresh chord can cover more time than a wash already
            // several seconds into its decay.
            let horizon = if steep && stop { 3400 } else if silent || (stop && short_tail) { 2600 } else { 1800 };
            let target = if pause { after - 6.0 } else { (db - 4.0).max(b.lufs - 12.0) };
            let deep = first.is_some_and(|x| x < db - 8.0);
            if let Some((dt, release)) = recovery(&head, end, target, horizon, deep) {
                // Leave a normal entrance alone if it already recovered.
                let recovered = dt == 0 && !pause && !stop && !silent && before <= after + 6.0;
                if !recovered && old + dt + 400 <= limit {
                    m.lengthen((old + dt + release).min(limit));
                }
            }
        }
        // A held ending can leave only a fraction of a beat for the
        // level change. Give the room time to follow the last note into
        // a soft intro, without releasing into the next rest.
        if m.duration_ms == old && soft_entry {
            let drop = before - after - m.in_gain_db.max(0.0);
            let fall = ((drop - 4.0) * 165.0).min(5600.0) as i64;
            let from = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
            let to = (from + fall).min(limit);
            let next = end + to - old;
            if to >= old + 600 && head.db(next, 5).is_some_and(|x| x >= after - 4.0) {
                let attack = (0..1600).step_by(STEP as usize).find(|&dt| head.db(next + dt, 3).is_some_and(|x| x > after + 8.0));
                m.lengthen(attack.map_or(to, |dt| (to + dt + 600).min(limit)));
            }
        }
        // A single pickup can give a false sense of recovery. Listen
        // through the next rest before letting the last reflection go.
        let at = end + m.duration_ms - old;
        if let (Some(hit), Some(rest)) = (head.db(at - 600, 5), head.db(at + 400, 4)) {
            if hit > rest + 7.0 && rest < db - 4.0 && db > -32.0 {
                if let Some((dt, release)) = recovery(&head, at + 600, db - 3.0, 2400, true) {
                    let to = m.duration_ms + 600 + dt + release;
                    if to <= limit {
                        m.lengthen(to);
                    }
                }
            }
        }
        if m.duration_ms > old {
            // The extra time can expose a downbeat beyond the original mix.
            if m.fader_ride.is_none() && after > before + 6.0 {
                settle(m, &head, &tail, before, b, room, fixed);
            }
            let next = end + m.duration_ms - old;
            landing = after.max(head.db(next, 10).unwrap_or(after));
            if soft_entry {
                landing = landing.min(head.db(next, 4).unwrap_or(landing) + 2.0);
            }
            db = before.min(landing);
        }
    }
    if !fixed && m.kind == TransitionKind::FilterRide && m.fader_ride.is_none() && a.vocals.is_empty() {
        m.fader_ride = returning_chord(m, &tail, before);
    }
    // A very short incoming track or a locked mix can leave too
    // little room to carry the drop with the return alone.
    if (drops || before - after > 8.0) && m.fader_ride.is_none() && closed && m.out_fade_start_ms >= 1800 {
        let end_ms = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
        let left = m.duration_ms - end_ms;
        let drop = before - after.min(low) - left as f32 * 0.005;
        if drop > 7.0 {
            let end_ms = (end_ms - 500).max(1500);
            let start_ms = (end_ms - 2400).max(0);
            let voice = sings_after(a, m.out_start_ms as f64 + m.out_heard_ms(start_ms as f64));
            // The main fade can be holding a timed last line above
            // the next singer. Do not undo that separation here.
            if !voice || a.vocals.is_empty() {
                let db = -(drop - 3.0).min(if voice { 5.5 } else { 9.0 });
                m.fader_ride = Some(FaderRide { approach: None, outgoing: true, window: Window { start_ms, end_ms }, db });
            }
        }
    }
    // Pick the end of the wash before moving the send. An earlier
    // send must not shorten the decay needed to cover a second rest.
    // A cut on the next song can coincide with a sharp final hit.
    // Move its whole envelope with the cue when priming the wash.
    let last_hit = m.fader_ride.is_some_and(|g| !g.outgoing && g.approach.is_some())
        && tail.db(m.out_start_ms - 600, 3).is_some_and(|db| db >= before)
        && tail.db(m.out_start_ms + 600, 4).is_some_and(|db| db < before - 10.0);
    if !primed && !fixed && m.kind == TransitionKind::ReverbWash && (m.fader_ride.is_none() || last_hit) && (6.0..=18.0).contains(&(before - landing))
        && prime(m, &tail, a, room) {
        db = before.min(landing + 6.0);
    }
    // A very fast exit can expose a quiet first beat even though
    // the next one is loud. Keep the return through a longer fade.
    if drops && before - landing <= 18.0 && m.out_fade_end_ms - m.out_fade_start_ms < 1000 {
        let at = m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64;
        if let Some(first) = head.db(at, 5) {
            landing = landing.min(first.max(landing - 6.0));
        }
    }
    // When the band takes several seconds to enter, a short decay
    // runs out of energy even with the return fully open.
    let mut quiet_seconds = 0;
    let sparse = m.kind != TransitionKind::ReverbWash && m.duration_ms >= 5000 && db > -26.0
        && (1000..=m.duration_ms - 1000).step_by(1000).any(|at| {
            let t = at as f64;
            let quiet = head.db(m.in_start_ms + m.in_sample_ms(t) as i64, 5).is_some_and(|v| v < db - 9.0)
                && tail.db(m.out_start_ms + m.out_heard_ms(t) as i64, 5).is_none_or(|v| v < db - 5.0);
            quiet_seconds = if quiet { quiet_seconds + 1 } else { 0 };
            quiet_seconds >= 4
        });
    let r = m.reverb.get_or_insert(Reverb {
        send: Window { start_ms: 0, end_ms: m.duration_ms },
        decay_s: 10.0, wet_db: 0.0, freeze_ms: 0, fill_break: true, low_cut_hz: 250.0, phrase_db: None, landing_db: None,
    });
    r.fill_break = true;
    // Let the pickup carry the mix. Holding the full outgoing chord
    // here can drown a quiet first word for the entire introduction.
    let lead = matches!(m.opening, Some(Opening::Lead { .. }));
    r.phrase_db = Some(if lead { db.min(-11.0) } else { db });
    r.landing_db = Some(landing);
    if m.kind == TransitionKind::ReverbWash {
        // Keep the low mids of the departing chord above the bass swap.
        r.low_cut_hz = r.low_cut_hz.min(180.0);
        // On a sparse intro allow at most 30 dB of decay between the
        // end of the send and the handoff. Busy intros keep a short accent.
        let pickup = if stop || silent || soft_entry { (m.duration_ms - r.send.end_ms) as f32 * 0.002 } else { 0.0 };
        // A quiet instrumental pickup may lead into a loud first word.
        // Keep the accent alive until the music rises under it.
        let mut lead = m.in_delay_ms;
        if head.db(m.in_start_ms, 4).is_some_and(|x| x < db - 12.0) {
            let horizon = (m.duration_ms - lead).clamp(0, 3000);
            let at = (0..horizon).step_by(STEP as usize)
                .find(|&t| head.db(m.in_start_ms + t, 2).is_some_and(|x| x > db - 6.0));
            lead += at.unwrap_or(horizon);
        }
        let decay = lead as f32 * if primed && lead > 2000 { 0.0035 } else { 0.002 };
        r.decay_s = r.decay_s.max(decay.max(pickup).min(10.0));
    } else {
        r.wet_db = 0.0;
        r.decay_s = r.decay_s.max(10.0);
        if sparse {
            r.low_cut_hz = r.low_cut_hz.min(150.0);
            r.decay_s = r.decay_s.max(LONG_BREAK_DECAY_S);
        }
        if pickup && m.out_tail.is_some() && m.in_delay_ms > 0 {
            // A long vocal hold can use up the decay before the
            // pickup starts. Keep the low mids of the fading chord
            // until the swap, with at most three more seconds of decay.
            r.low_cut_hz = r.low_cut_hz.min(180.0);
            r.decay_s = r.decay_s.max((m.in_delay_ms as f32 * 0.001).min(13.0));
        }
        r.send.end_ms = m.duration_ms;
    }
    if let Some(Opening::Lead { window, .. }) = m.opening {
        if window.end_ms - m.in_delay_ms > 5000 {
            r.decay_s = r.decay_s.min(9.0);
            r.wet_db = r.wet_db.min(-5.0);
        }
    }
    ring_through_rest(m, b, &head);
}

/// The earlier bar-level estimate can mistake a soft phrase, a fade
/// or even a delayed entrance for a gap. Check the finished faders on
/// both source clocks. A real hole must be quieter than either side.
pub(super) fn finish_room(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(mut room) = m.reverb else { return };
    if m.kind == TransitionKind::ReverbWash {
        // A planned accent uses only the departing song. Let it decay
        // naturally instead of feeding the new singer back into it.
        room.fill_break = false;
        room.wet_db -= 6.0;
        m.reverb = Some(room);
        m.room_tail_ms = 0;
        return;
    }
    if !room.fill_break {
        return;
    }
    let gap = m.echo.is_none() && m.brake.is_none() && m.opening.is_none()
        && deep_pause(m, a, b).unwrap_or(false);
    if gap {
        room.wet_db = room.wet_db.min(-10.0);
        m.reverb = Some(room);
    } else {
        m.reverb = None;
        m.room_tail_ms = 0;
    }
}

fn deep_pause(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<bool> {
    let tail = Levels::outro(a)?;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let before = tail.db(m.out_start_ms - 1000, 5)?;
    let after = head.db(m.in_start_ms + m.in_song_ms(m.duration_ms as f64) as i64, 5)?;
    let limit = 10f64.powf((before.min(after) - 14.0).min(-33.0) as f64 / 10.0);
    let gains = deck_gains(m);
    let mut quiet = 0;
    for ms in (STEP / 2..m.duration_ms).step_by(STEP as usize) {
        let t = ms as f64;
        let (x, y) = gains(t);
        let out = if x > 0.0 { x * x * tail.power(m.out_start_ms + m.out_heard_ms(t) as i64)? } else { 0.0 };
        let inc = if y > 0.0 { y * y * head.power(m.in_start_ms + m.in_sample_ms(t) as i64)? } else { 0.0 };
        quiet = if out + inc < limit { quiet + STEP } else { 0 };
        if quiet >= 600 {
            return Some(true);
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::DJ_DRIFT_LIMIT;
    use crate::types::BarProfile;

    fn bass_intro_tracks() -> (TrackAnalysis, TrackAnalysis) {
        let n = Edge::LEVELS;
        let mut tail = Edge { levels: vec![24; n], parts: vec![160; 4 * n], bass_percent: vec![0; n], ..Default::default() };
        // At 54 s the last strong block gives way to six seconds of decay.
        tail.levels[267..274].copy_from_slice(&[30, 36, 42, 48, 54, 60, 68]);
        tail.levels[274..].fill(80);
        let a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 60_000, vocal_end_ms: 51_000, bpm: 120.0, lufs: -12.0,
            tail: Some(tail), ..Default::default()
        };
        let b = TrackAnalysis {
            duration_ms: 240_000, silence_end_ms: 240_000, vocal_start_ms: 90_000, vocal_end_ms: 200_000,
            bpm: 95.0, lufs: -12.0, head: Some(Edge {
                levels: vec![24; n], bass_percent: vec![98; n], mids: vec![70; n], highs: vec![90; n],
                parts: vec![160; 4 * n], ..Default::default()
            }), ..Default::default()
        };
        (a, b)
    }

    fn bass_intro_plan(a: &TrackAnalysis, b: &TrackAnalysis) -> TransitionPlan {
        let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: false, line: None, over: None };
        let s = AutoMixSettings { style: crate::types::MixStyle::Dj, filter_effects: true, bass_swap: true, ..Default::default() };
        let p = over_bass(a, b, room, &s).unwrap();
        assert_eq!((p.in_start_ms, p.duration_ms), (50_000, 40_000));
        assert_eq!(p.in_start_ms + p.duration_ms, b.vocal_start_ms);
        assert!(p.tempo_ratio == 1.0 && p.in_rates.is_empty() && p.out_rates.is_empty());
        assert_eq!(p.takeover_ms, Some(p.out_fade_end_ms));
        assert!(p.out_fade_end_ms - p.out_fade_start_ms >= 300);
        p
    }

    #[test]
    fn bass_intro_keeps_the_last_bar_until_the_new_record_has_an_answer() {
        let (mut a, mut b) = bass_intro_tracks();
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let room = Room { out_dur: a.duration_ms, in_dur: b.duration_ms, max_len: 40_000, slows: None, loose: false, line: None, over: None };
            let s = AutoMixSettings { style: crate::types::MixStyle::Dj, filter_effects: true, bass_swap: true, ..Default::default() };
            over_bass(a, b, room, &s).unwrap()
        };
        a.stop_ms = 56_000;
        a.vocal_end_ms = 45_000;
        let t = a.tail.as_mut().unwrap();
        t.levels.fill(24);
        t.highs = vec![68; Edge::LEVELS];
        t.bass_percent.fill(75);
        t.parts[..Edge::LEVELS].fill(28);
        // A noise tail without a pulse is already dissolving on its own.
        assert_eq!(mix(&a, &b).in_start_ms, 50_000);
        a.outro_stability = 0.9;
        let p = mix(&a, &b);
        assert_eq!(p.out_start_ms + p.out_heard_until_ms() as i64, a.stop_ms);
        let answer = b.vocal_start_ms - p.in_start_ms;
        assert_eq!(answer, p.duration_ms - 750);
        assert_eq!(p.takeover_ms, Some(answer));
        let swap = p.bass_swap.unwrap();
        assert_eq!((swap.at_ms, swap.len_ms), (answer, 750));
        assert_eq!(p.out_tail.unwrap().end_ms, p.duration_ms);
        assert!(p.low_pass.is_none());
        assert_eq!(p.out_fade_start_ms, p.duration_ms - 3_000);
        a.tail.as_mut().unwrap().bass_percent[..270].fill(30);
        assert!(mix(&a, &b).out_tail.is_none());

        // A sustained bright chord has no kick to keep. Close its top
        // over two bars without starting the volume fade that early.
        let t = a.tail.as_mut().unwrap();
        t.bass_percent.fill(75);
        t.parts[..Edge::LEVELS].fill(88);
        t.highs.fill(36);
        let p = mix(&a, &b);
        assert_eq!(p.out_fade_start_ms, p.duration_ms - 2_000);
        assert_eq!(p.low_pass.unwrap().start_ms, p.duration_ms - 4_000);
        assert_eq!(p.out_fade_end_ms, p.duration_ms);
        assert_eq!(p.in_start_ms, 50_750);

        // Leave the entire pickup alone if it means skipping beyond
        // the measured bass, a quarter of B, or a late word on A.
        b.vocal_start_ms = 100_000;
        assert_eq!(mix(&a, &b).in_start_ms, 60_000);
        b.vocal_start_ms = 90_000;
        b.duration_ms = 200_000;
        assert_eq!(mix(&a, &b).in_start_ms, 50_000);
        b.duration_ms = 240_000;
        a.vocals.push(crate::types::VocalSpan { start_ms: 54_000, end_ms: 55_900 });
        assert_eq!(mix(&a, &b).in_start_ms, 50_000);
        a.vocals.clear();
        a.tail.as_mut().unwrap().parts.clear();
        assert_eq!(mix(&a, &b).in_start_ms, 50_000);
    }

    #[test]
    fn bass_intro_gives_the_last_note_room_before_answering_an_abrupt_release() {
        let (a, b) = bass_intro_tracks();
        let p = bass_intro_plan(&a, &b);
        assert_eq!(p.out_start_ms + p.duration_ms, 56_000);
        assert_eq!(p.out_start_ms + p.out_fade_start_ms, 54_000);
        assert_eq!(p.out_fade_end_ms, p.duration_ms);
        let swap = p.bass_swap.unwrap();
        assert_eq!(p.out_start_ms + swap.at_ms + swap.len_ms / 2, 54_000);
        assert_eq!(p.in_high_pass.unwrap().end_ms, swap.at_ms);
        assert!(swap.at_ms + swap.len_ms <= p.out_fade_end_ms);
        let mut riff = b.clone();
        riff.head.as_mut().unwrap().mids[30] = 24;
        assert!(bass_cue(&riff, p.duration_ms).is_none());
    }

    #[test]
    fn bass_intro_respects_four_bars_and_the_remaining_skip_budget() {
        let (mut a, b) = bass_intro_tracks();
        a.bpm = 144.0;
        a.vocal_end_ms = 0;
        a.tail.as_mut().unwrap().levels.copy_within(6.., 0);
        let p = bass_intro_plan(&a, &b);
        assert_eq!(p.out_start_ms + p.duration_ms, 52_800 + 2_080);

        // A cold stop already skips ten seconds. Another 3.92 s is
        // within budget, another 5.12 s would cut too much.
        a.stop_ms = 50_000;
        a.tail.as_mut().unwrap().levels.copy_within(44.., 0);
        assert_eq!(bass_intro_plan(&a, &b).out_start_ms + 40_000, 46_080);
        a.tail.as_mut().unwrap().levels.copy_within(6.., 0);
        let p = bass_intro_plan(&a, &b);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, a.stop_ms);
    }

    #[test]
    fn bass_intro_leaves_gradual_fades_returns_and_held_words_alone() {
        let (a, b) = bass_intro_tracks();
        for change in [
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[262..270].fill(40),
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[270..280].fill(54),
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[285] = 58,
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels.truncate(299),
            |a: &mut TrackAnalysis| a.silence_start_ms = 16_001,
            |a: &mut TrackAnalysis| a.vocals.push(crate::types::VocalSpan { start_ms: 53_000, end_ms: 55_000 }),
            |a: &mut TrackAnalysis| {
                a.vocal_end_ms = 53_400;
                a.vocals.push(crate::types::VocalSpan { start_ms: 50_000, end_ms: a.vocal_end_ms });
                a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 265..][..9].fill(32);
            },
        ] {
            let mut other = a.clone();
            change(&mut other);
            let p = bass_intro_plan(&other, &b);
            assert_eq!(p.out_start_ms + p.out_fade_end_ms, 60_000);
            assert_eq!(p.bass_swap.unwrap().len_ms, 2_000);
        }
    }

    #[test]
    fn bass_intro_closes_only_existing_space_after_an_instrumental_swell() {
        let (mut a, b) = bass_intro_tracks();
        a.vocal_end_ms = 55_000;
        let levels = &mut a.tail.as_mut().unwrap().levels;
        levels[..276].fill(24);
        levels[276..286].fill(86);
        levels[286..291].copy_from_slice(&[82, 78, 74, 70, 66]);
        levels[291..].copy_from_slice(&[62, 58, 54, 48, 46, 40, 36, 30, 32]);
        let p = bass_intro_plan(&a, &b);
        assert_eq!(p.out_start_ms + p.out_fade_end_ms, 60_000);
        assert_eq!(p.out_start_ms + p.out_fade_start_ms, 59_400);
        assert_eq!(p.out_start_ms + p.duration_ms, 61_000);
        assert_eq!(p.in_high_pass.unwrap().end_ms, p.bass_swap.unwrap().at_ms);
        for change in [
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[276..291].fill(48),
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[295] = 26,
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().levels[291..297].fill(60),
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().parts[4 * Edge::LEVELS - 2] = 32,
            |a: &mut TrackAnalysis| a.tail.as_mut().unwrap().bass_percent[299] = 90,
        ] {
            let mut other = a.clone();
            change(&mut other);
            let p = bass_intro_plan(&other, &b);
            assert_eq!(p.out_start_ms + p.duration_ms, 62_000);
        }
        a.vocal_end_ms = 50_000;
        let p = bass_intro_plan(&a, &b);
        assert_eq!(p.out_start_ms + p.duration_ms, 60_000);
        assert_eq!(p.out_fade_start_ms, 34_000);
    }

    #[test]
    fn a_quiet_solo_can_answer_the_refrain_in_a_measured_rest() {
        let n = Edge::LEVELS;
        let mut tail = Edge { parts: vec![32; 4 * n], ..Edge::default() };
        tail.parts[3 * n + 258..3 * n + 260].fill(72);
        let mut a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 60_000, exit_ms: 48_000, vocal_end_ms: 59_000, bpm: 120.0, lufs: -14.0,
            tail: Some(tail), outro_bars: (0..6).map(|i| BarProfile {
                start_ms: 48_000 + i * 2_000, level_db: -4.0 * i as f32, pulse: 1.0, voice: 1.0,
                repeat4: Some(0.75), ..Default::default()
            }).collect(), ..Default::default()
        };
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 16_000, slows: None, loose: false, line: None, over: None };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 44_000, 0, 14_000, String::new());
        m.in_delay_ms = 4_000;
        m.vocal_duck = Some(VocalDuck { until_ms: 4_000, release_ms: 1_000, db: -12.0, hz: 1_000.0 });
        m.out_tail = Some(crate::types::Tail { db: -12.0, end_ms: 14_000 });
        m.opening = Some(Opening::Lead { window: Window { start_ms: 4_000, end_ms: 5_800 }, from_db: 10.0, to_db: 7.0 });
        let next = after_refrain(&m, &a, room).unwrap();
        assert_eq!(next.out_start_ms + next.in_delay_ms, 52_000);
        assert!(next.out_fade_end_ms < next.in_delay_ms && next.vocal_duck.is_none() && next.out_tail.is_none());
        assert!(matches!(next.opening, Some(Opening::Lead { window: Window { start_ms: 8_000, end_ms: 9_800 }, .. })));
        a.outro_bars[2].repeat4 = None;
        assert!(after_refrain(&m, &a, room).is_none());
        a.outro_bars[2].repeat4 = Some(0.75);
        a.tail.as_mut().unwrap().parts.fill(32);
        assert!(after_refrain(&m, &a, room).is_none());
    }

    #[test]
    fn a_bar_between_singers_moves_the_incoming_deck_as_a_whole() {
        let grid = |from: i64| (0..41).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
        let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, outro_beats: grid(40_000), ..Default::default() };
        let mut head = Edge { levels: vec![28; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() };
        head.parts[..Edge::LEVELS].fill(32);
        let mut b = TrackAnalysis {
            duration_ms: 60_000, bpm: 120.0, lufs: -14.0, vocal_start_ms: 14_000, vocal_end_ms: 55_000,
            intro_beats: grid(0), head: Some(head), ..Default::default()
        };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 17_000, String::new());
        m.in_delay_ms = 2_000;
        (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: 180.0 });
        (m.out_fade_start_ms, m.out_fade_end_ms) = (14_200, 15_700);
        m.out_tail = Some(crate::types::Tail { db: -7.0, end_ms: 16_000 });
        let mut next = m.clone();
        let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
        trade_last_line(&mut next, &a, &b, room, DJ_DRIFT_LIMIT);
        assert_eq!(next.out_heard_until_ms(), m.out_heard_until_ms());
        assert_eq!(next.wall_of_in_song(14_000.0) - next.out_heard_until_ms(), 2_000.0);
        assert_eq!(next.in_song_ms(next.duration_ms as f64), m.in_song_ms(m.duration_ms as f64));
        assert_eq!(next.bass_swap.unwrap().at_ms, 6_000);
        assert_eq!(next.echo.unwrap().delay_ms, 750);
        // The repeats are far enough under a full verse. A soft one needs them to step back as it starts.
        let measured = TrackAnalysis { lufs: -14.0, tail: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }), ..a.clone() };
        let verse = |level: u8| {
            let (mut b, mut q) = (b.clone(), m.clone());
            b.vocal_start_ms = 13_500;
            b.head.as_mut().unwrap().levels[67..].fill(level);
            trade_last_line(&mut q, &measured, &b, room, DJ_DRIFT_LIMIT);
            (q.wall_of_in_song(13_500.0) as i64, q.echo.unwrap().duck)
        };
        assert_eq!(verse(28).1, None);
        let (word, duck) = verse(52);
        let duck = duck.unwrap();
        assert!(duck.at_ms + duck.len_ms == word && (-8.0..-4.0).contains(&duck.db), "{duck:?} for {word}");
        let mut capped = m.clone();
        trade_last_line(&mut capped, &a, &b, Room { max_len: 18_000, ..room }, DJ_DRIFT_LIMIT);
        assert!(capped.sounds_same(&m), "the extra bar would exceed the mix length");
        b.intro_beats.clear();
        let mut unmeasured = m.clone();
        trade_last_line(&mut unmeasured, &a, &b, room, DJ_DRIFT_LIMIT);
        assert!(unmeasured.sounds_same(&m));
        b.head.as_mut().unwrap().parts.fill(140);
        let mut bass = m.clone();
        trade_last_line(&mut bass, &a, &b, room, DJ_DRIFT_LIMIT);
        assert_eq!(bass.in_delay_ms, m.in_delay_ms);
        assert!(bass.out_fade_start_ms < m.out_fade_start_ms && bass.in_eq.is_none() && bass.echo.is_none());
        let tail = bass.out_tail.unwrap();
        assert!(tail.db + bass.out_eq.unwrap().mid.unwrap().db > -10.0);
        assert!((1..=500).contains(&(tail.end_ms - bass.out_fade_end_ms)));
    }

    #[test]
    fn leave_a_sparse_verse_room_only_while_the_lift_has_headroom() {
        use crate::types::BandMove;
        let (mut m, mut a, mut b) = under(18, 62);
        (a.lufs, b.lufs, b.bpm) = (-10.0, -25.0, 120.0);
        (a.vocal_end_ms, b.vocal_start_ms, b.vocal_end_ms) = (51_000, 18_000, 52_000);
        b.head.as_mut().unwrap().parts = vec![120; 4 * Edge::LEVELS];
        m.bass_swap = Some(BassSwap { at_ms: 14_000, len_ms: 2_000, cut_hz: 180.0 });
        m.in_gain_db = 9.0;
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 16_000, end_ms: 40_000 }, db: 4.0 });
        let cut = Some(BandMove { window: Window { start_ms: 0, end_ms: 10_000 }, db: -3.0 });
        m.out_eq = Some(DeckEq { low: None, mid: cut, high: cut });
        let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
        let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut q = m.clone();
            trade_last_line(&mut q, a, b, room, DJ_DRIFT_LIMIT);
            q
        };
        let q = play(&m, &a, &b);
        assert_eq!((q.bass_swap, q.duration_ms, q.in_start_ms), (m.bass_swap, m.duration_ms, m.in_start_ms));
        assert!(q.out_fade_start_ms < m.out_fade_start_ms && q.out_fade_end_ms <= b.vocal_start_ms);
        let lift = q.fader_ride.unwrap();
        assert!(lift.db > 4.0 && lift.db <= 8.0 && lift.window.start_ms == q.duration_ms);
        let leveled = TransitionPlan { in_gain_db: 0.0, ..m.clone() };
        assert_eq!(play(&leveled, &a, &b), leveled, "no second trim over ReplayGain");
        let late = TrackAnalysis { vocal_end_ms: 57_000, ..a.clone() };
        assert_eq!(play(&m, &late, &b), m, "the last line still needs the lead");
        b.head.as_mut().unwrap().levels[170] = 10;
        assert_eq!(play(&m, &a, &b), m, "the next loud entrance is inside the release");
        b.head.as_mut().unwrap().levels.truncate(160);
        assert_eq!(play(&m, &a, &b), m, "missing levels cannot vouch for the release");
    }

    #[test]
    fn let_a_quiet_pickup_answer_a_fading_singer_but_keep_a_clear_last_word() {
        let grid = |from: i64| (0..=40).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
        let (mut m, mut a, mut b) = under(28, 62);
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -12.0, -25.0);
        a.outro_beats = grid(40_000);
        (a.vocal_end_ms, a.silence_end_ms) = (56_000, 60_000);
        b.intro_beats = grid(0);
        (b.vocal_start_ms, b.vocal_end_ms) = (16_000, 52_000);
        b.head.as_mut().unwrap().parts = vec![140; 4 * Edge::LEVELS];
        (m.in_fade_end_ms, m.out_fade_start_ms) = (2_000, 12_000);
        m.bass_swap.as_mut().unwrap().at_ms = 3_000;
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_000, end_ms: 16_000 }, db: 4.0 });
        let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
        let play = |m: &TransitionPlan, b: &TrackAnalysis| {
            let mut q = m.clone();
            trade_last_line(&mut q, &a, b, room, DJ_DRIFT_LIMIT);
            q
        };
        let q = play(&m, &b);
        assert_eq!(q.in_delay_ms, 2_000);
        assert_eq!(q.wall_of_in_song(16_000.0), 18_000.0);
        assert_eq!(q.out_fade_end_ms, 16_000);
        assert!(q.bass_swap.unwrap().at_ms >= 12_000);
        assert_eq!(q.fader_ride.unwrap().db, 7.5);

        let mut clear = m.clone();
        clear.out_fade_start_ms = 16_500;
        assert_eq!(play(&clear, &b).in_delay_ms, 0);
        b.head.as_mut().unwrap().levels[130..140].fill(32);
        assert_eq!(play(&m, &b).in_delay_ms, 0, "the verse gets loud on its own");
    }

    #[test]
    fn let_a_quiet_singer_enter_two_bars_before_the_last_drums_finish() {
        let grid = |from: i64| (0..=40).map(|i| crate::types::Beat { at_ms: from + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        let (mut m, mut a, mut b) = under(28, 62);
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -12.0, -25.0);
        a.outro_beats = grid(40_000);
        a.silence_end_ms = 60_000;
        b.intro_beats = grid(0);
        (b.vocal_start_ms, b.vocal_end_ms) = (10_000, 52_000);
        b.head.as_mut().unwrap().parts = vec![140; 4 * Edge::LEVELS];
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 4_000);
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 12_500, end_ms: 30_000 }, db: 3.0 });
        let room = Room::new(Some(&a), Some(&b), 0, 0, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
        let play = |b: &TrackAnalysis| {
            let mut q = m.clone();
            trade_last_line(&mut q, &a, b, room, DJ_DRIFT_LIMIT);
            q
        };
        let q = play(&b);
        assert_eq!(q.in_delay_ms, 6_000);
        assert_eq!(q.wall_of_in_song(10_000.0), 16_000.0);
        assert_eq!(q.bass_swap, m.bass_swap);
        assert_eq!(q.fader_ride.unwrap().db, 7.5);

        // A hit after the first sixteen seconds still falls under
        // the raised fader if the lift continues for another bar.
        b.head.as_mut().unwrap().levels[136..140].fill(22);
        assert!(play(&b).sounds_same(&m));
    }

    #[test]
    fn only_a_quiet_first_verse_can_keep_the_lift_after_the_handoff() {
        let grid = |from: i64| (0..41).map(|i| crate::types::Beat { at_ms: from + i * 500, sure: true, downbeat: i % 4 == 0 }).collect();
        let a = TrackAnalysis {
            duration_ms: 60_000, silence_end_ms: 59_000, bpm: 120.0, outro_beats: grid(40_000), ..Default::default()
        };
        let mut b = TrackAnalysis {
            bpm: 120.0, lufs: -24.0, vocal_start_ms: 14_000, vocal_end_ms: 55_000,
            intro_beats: grid(0),
            head: Some(Edge { levels: vec![60; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() }), ..Default::default()
        };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 16_000, String::new());
        m.in_delay_ms = 2_000;
        (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 500, cut_hz: 180.0 });
        (m.out_fade_start_ms, m.out_fade_end_ms) = (14_500, 16_000);
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_500, end_ms: 16_000 }, db: 4.0 });
        let mut quiet = m.clone();
        let room = Room::new(Some(&a), None, 0, 60_000, &AutoMixSettings { max_transition_s: 20.0, ..Default::default() });
        trade_last_line(&mut quiet, &a, &b, Room { out_dur: 56_000, ..room }, DJ_DRIFT_LIMIT);
        assert!(quiet.bass_swap.unwrap().at_ms > m.bass_swap.unwrap().at_ms);
        assert_eq!(quiet.fader_ride.unwrap().window.start_ms, m.duration_ms);
        assert_eq!(quiet.out_heard_until_ms(), m.out_heard_until_ms());
        // A little more of the recorded ending lets the quiet figure
        // answer the release. Move the entire tempo curve with it.
        m.bend = Some(crate::types::Bend { start_ms: 2_000, end_ms: 14_000 });
        let mut reply = m.clone();
        trade_last_line(&mut reply, &a, &b, room, DJ_DRIFT_LIMIT);
        assert_eq!(reply.in_delay_ms, 4_000);
        assert_eq!(reply.bend.unwrap().start_ms, reply.in_delay_ms);
        assert_eq!(reply.out_heard_until_ms(), 17_000.0);
        assert_eq!(reply.wall_of_in_song(14_000.0), 18_000.0);
        assert_eq!(reply.fader_ride.unwrap().window.start_ms, 18_000);
        let mut chorus = a.clone();
        chorus.tail = Some(Edge { levels: vec![16; Edge::LEVELS], ..Edge::default() });
        let mut soft = m.clone();
        trade_last_line(&mut soft, &chorus, &b, room, DJ_DRIFT_LIMIT);
        assert_eq!(soft.bend, m.bend);
        assert_eq!(soft.in_delay_ms, m.in_delay_ms, "no extra bar at a much lower level");
        assert_eq!(soft.wall_of_in_song(14_000.0), soft.out_fade_end_ms as f64);
        assert!(soft.out_fade_start_ms <= 10_000 && soft.out_heard_until_ms() <= soft.duration_ms as f64);
        chorus.vocal_end_ms = 56_000;
        let mut sustained = m.clone();
        trade_last_line(&mut sustained, &chorus, &b, room, DJ_DRIFT_LIMIT);
        assert_eq!(sustained.in_delay_ms, reply.in_delay_ms, "keep the last word clear");
        b.head.as_mut().unwrap().levels[91] = 18;
        let mut loud = m.clone();
        trade_last_line(&mut loud, &a, &b, room, DJ_DRIFT_LIMIT);
        assert!(loud.sounds_same(&m));
    }

    #[test]
    fn a_band_resolving_into_a_first_line_can_ring_out_on_its_own() {
        let mut tail = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        tail.levels[255..].fill(70);
        let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -12.0, exit_ms: 51_000, vocal_end_ms: 41_000, tail: Some(tail), ..TrackAnalysis::default() };
        let mut head = Edge { parts: vec![100; 4 * Edge::LEVELS], ..Edge::default() };
        head.parts[3 * Edge::LEVELS + 60..].fill(32);
        let mut b = TrackAnalysis { lufs: -12.0, vocal_start_ms: 12_000, vocal_end_ms: 45_000, head: Some(head), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 2_000, 18_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms) = (4_000, 11_000);
        m.bass_swap = Some(BassSwap { at_ms: 9_000, len_ms: 1_000, cut_hz: 180.0 });
        assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "the first line would cover the last chord");
        m.in_delay_ms = 1_000;
        assert_eq!(leaves_playing(&m, &a, &b), Some(1.0), "the first line lands on the release");
        m.out_fade_start_ms = 5_000;
        assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "the band is already fading away");
        m.out_fade_start_ms = 11_000;
        b.head.as_mut().unwrap().parts.fill(90);
        assert_eq!(leaves_playing(&m, &a, &b), Some(0.4), "a quiet spoken intro needs more room");
    }

    #[test]
    fn two_open_faders_hand_over_with_the_bass() {
        let edge = Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() });
        let song = TrackAnalysis { duration_ms: 60_000, head: edge.clone(), tail: edge, ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms) = (1000, 9000);
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 6000, len_ms: 2000, cut_hz: 180.0 });
        assert!(takeover(&m, &song, &song).unwrap().abs_diff(7000) <= STEP as u64);

        let mut bass = song.clone();
        bass.head.as_mut().unwrap().bass_percent = vec![90; Edge::LEVELS];
        m.vocal_duck = Some(crate::types::VocalDuck { until_ms: 9500, release_ms: 500, db: -18.0, hz: 1000.0 });
        let transfer = takeover(&m, &song, &bass).unwrap();
        assert!((7000..8000).contains(&transfer), "bass takes over at {transfer}");
    }

    #[test]
    fn a_single_hit_does_not_take_the_title_during_a_long_blend() {
        let edge = |level| Some(Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() });
        let a = TrackAnalysis { duration_ms: 60_000, lufs: -12.0, tail: edge(32), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { lufs: -18.0, head: edge(66), ..TrackAnalysis::default() };
        let levels = &mut b.head.as_mut().unwrap().levels;
        levels[7] = 4;
        levels[30..].fill(32);
        let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms) = (1000, 9000);
        for trim in [0.0, 6.0] {
            m.in_gain_db = trim;
            m.takeover_ms = takeover(&m, &a, &b);
            assert_eq!(crate::automix::mixer::crossover_ms(&m), 6000);
        }
        b.head.as_mut().unwrap().levels.clear();
        assert_eq!(takeover(&m, &a, &b), None);
        let mut other = m.clone();
        other.takeover_ms = None;
        assert!(m.sounds_same(&other));
        m.squeeze(8000);
        assert_eq!(m.takeover_ms, None);
    }

    #[test]
    fn a_quiet_beat_is_still_an_echo_source_unless_the_music_has_faded() {
        let mut a = TrackAnalysis {
            duration_ms: 60_000, tail: Some(Edge { levels: vec![60; Edge::LEVELS], ..Edge::default() }),
            ..TrackAnalysis::default()
        };
        assert!(!faded_beat(&a, 40_000));
        a.tail.as_mut().unwrap().levels[193..198].fill(28);
        assert!(faded_beat(&a, 40_000));
        assert!(!faded_beat(&a, 0));
    }

    #[test]
    fn a_short_lock_needs_a_beat_loud_enough_to_mix_over() {
        let mut tail = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
        tail.levels[245..250].fill(86);
        tail.levels[250..].fill(102);
        let a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { head: Some(Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 3200, String::new());
        assert!(spent_lock(&m, &a, &b));
        m.duration_ms = 8000;
        assert!(!spent_lock(&m, &a, &b));
        m.duration_ms = 3200;
        b.head.as_mut().unwrap().levels.fill(68);
        assert!(!spent_lock(&m, &a, &b));
    }

    #[test]
    fn start_on_the_note_before_a_return_unless_it_would_cover_a_word() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let mut levels = [40; Edge::LEVELS];
        levels[245..250].fill(84);
        let tail = Levels { start: 0, data: &levels };
        let mut a = TrackAnalysis { vocal_end_ms: 49_000, ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
        assert!(!catch_answer(&mut m, &tail, &a, -23.0, room));
        a.vocal_end_ms = 48_000;
        assert!(!catch_answer(&mut m, &tail, &a, -23.0, Room { max_len: 7000, ..room }));
        assert!(catch_answer(&mut m, &tail, &a, -23.0, room));
        assert_eq!(m.out_start_ms, 48_600);
        assert_eq!(m.out_start_ms + m.out_fade_end_ms, 56_000);
        assert_eq!(m.in_start_ms, 0);
    }

    #[test]
    fn let_a_spoken_answer_finish_before_the_first_sung_line() {
        let mut levels = [80; Edge::LEVELS];
        levels[265..].fill(42);
        let tail = Levels { start: 0, data: &levels };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 9000, String::new());
        m.in_fade_end_ms = 1400;
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 0, len_ms: 1400, cut_hz: 180.0 });
        let mut b = TrackAnalysis { vocal_start_ms: 9000, vocal_end_ms: 45_000, ..TrackAnalysis::default() };
        leave_answer_clear(&mut m, &tail, &b, -30.0);
        assert_eq!(m.in_delay_ms, 0, "an instrumental opening can play underneath");
        b.vocal_start_ms = 100;
        leave_answer_clear(&mut m, &tail, &b, -30.0);
        assert!(m.in_delay_ms > 3000 && m.in_fade_end_ms <= m.duration_ms);
        assert_eq!(m.bass_swap.unwrap().at_ms, m.in_delay_ms);
        assert_eq!(m.in_fade_start_ms, m.out_fade_start_ms);
        assert_eq!((m.in_start_ms, m.out_fade_end_ms), (0, 9000));
    }

    #[test]
    fn only_a_sustained_hole_needs_a_longer_return() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 10_000, slows: None, loose: false, line: None, over: None };
        let mut tail = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
        tail.levels[260..].fill(72);
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let plan = |seconds: usize| {
            let mut head = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
            head.levels[10..10 + 5 * seconds].fill(64);
            let b = TrackAnalysis { duration_ms: room.in_dur, head: Some(head), intro_bars: vec![BarProfile::default()], lufs: -14.0, ..TrackAnalysis::default() };
            let mut m = super::super::blank(TransitionKind::BeatMatched, 50_000, 0, 10_000, String::new());
            support(&mut m, &a, &b, room);
            assert_eq!(m.duration_ms, 10_000);
            m.reverb.unwrap()
        };
        let (short, long) = (plan(1), plan(5));
        assert!(short.decay_s < long.decay_s && short.low_cut_hz > long.low_cut_hz);
        assert_eq!(short.send.end_ms, long.send.end_ms);
    }

    #[test]
    fn a_spoken_pickup_can_answer_the_last_phrase_instead_of_singing_over_it() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(48)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut head = edge(24);
        head.levels[..10].fill(80);
        head.levels[3] = 100;
        let b = TrackAnalysis {
            duration_ms: room.in_dur, vocal_start_ms: 100, vocal_end_ms: 15000,
            intro_bars: vec![BarProfile::default()], head: Some(head), ..TrackAnalysis::default()
        };
        let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 4000, String::new());
        m.out_fade_end_ms = 1400;
        m.in_fade_end_ms = 300;
        let mut stop = m.clone();
        support(&mut m, &a, &b, room);
        assert_eq!(m.in_delay_ms, m.out_fade_end_ms);
        assert_eq!(m.in_start_ms, 0);
        assert!(matches!(m.opening, Some(Opening::Pickup { end_ms: 3400, .. })));
        assert!(m.duration_ms <= room.max_len);

        let mut stopped = a;
        stopped.tail.as_mut().unwrap().levels[250..].fill(104);
        support(&mut stop, &stopped, &b, room);
        assert_eq!(stop.out_start_ms + stop.in_delay_ms, 50_000);
        assert!(matches!(stop.opening, Some(Opening::Pickup { .. })));
    }

    #[test]
    fn a_quiet_line_can_enter_under_a_recorded_fade_but_not_over_a_reply() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let mut tail = edge(24);
        tail.levels[Edge::LEVELS - 40..].fill(66);
        let mut a = TrackAnalysis {
            duration_ms: room.out_dur, vocal_end_ms: 54_800, tail: Some(tail),
            outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let mut head = edge(20);
        head.levels[..20].fill(64);
        let b = TrackAnalysis {
            duration_ms: room.in_dur, vocal_end_ms: 50_000, head: Some(head),
            intro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let mix = |a: &TrackAnalysis| {
            let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
            m.out_fade_start_ms = 4800;
            m.in_delay_ms = 4800;
            m.in_fade_start_ms = 4800;
            m.in_fade_end_ms = 5100;
            support(&mut m, a, &b, room);
            assert!(m.out_start_ms + m.out_fade_end_ms >= a.vocal_end_ms);
            m
        };
        let p = mix(&a);
        let enter = p.out_start_ms + p.in_delay_ms;
        assert!((52_000..=52_400).contains(&enter), "quiet line begins at {enter}");
        assert!(enter + 4000 > a.vocal_end_ms);
        assert!(matches!(p.opening, Some(Opening::Lead { window, .. }) if window.start_ms == p.in_delay_ms));
        a.vocals.push(crate::types::VocalSpan { start_ms: 53_000, end_ms: 54_800 });
        assert_eq!(mix(&a).in_delay_ms, 4800);
        a.vocals.clear();
        a.tail.as_mut().unwrap().levels[Edge::LEVELS - 28..].fill(24);
        assert_eq!(mix(&a).in_delay_ms, 4800);
    }

    #[test]
    fn an_exposed_first_line_stays_together_after_the_last_word() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis {
            duration_ms: room.out_dur, vocal_end_ms: 52_000, tail: Some(edge(30)),
            outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let mut head = edge(20);
        head.levels[..30].fill(68);
        head.levels[18..30].fill(54);
        let mut b = TrackAnalysis {
            duration_ms: room.in_dur, vocal_start_ms: 3600, vocal_end_ms: 50_000, head: Some(head),
            intro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let mut timed = b.clone();
        timed.vocals.push(crate::types::VocalSpan { start_ms: 3600, end_ms: 5100 });
        protect_pickup(&mut timed);
        assert_eq!(timed.vocal_start_ms, 3600);
        protect_pickup(&mut b);
        assert_eq!(b.vocal_start_ms, 0);
        let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 4000, String::new());
        m.out_fade_end_ms = 3000;
        m.in_fade_end_ms = 500;
        for (next, limit) in [(&timed, room.max_len), (&b, 5500)] {
            let mut short = m.clone();
            support(&mut short, &a, next, Room { max_len: limit, ..room });
            assert!(!matches!(short.opening, Some(Opening::Lead { .. })));
            assert!(short.duration_ms <= limit);
        }
        support(&mut m, &a, &b, room);
        assert_eq!(m.in_start_ms, 0);
        assert_eq!(m.out_start_ms + m.in_delay_ms, a.vocal_end_ms);
        let Some(Opening::Lead { window, from_db, to_db }) = m.opening else { panic!("{m:?}") };
        assert_eq!((window.start_ms, window.end_ms), (m.in_delay_ms, m.in_delay_ms + 6000));
        assert!(from_db <= 20.0 && from_db > to_db && to_db > 0.0);
        assert!(window.end_ms <= m.duration_ms && m.duration_ms <= room.max_len);
        preroll(&mut m, 500);
        let Some(Opening::Lead { window: shifted, .. }) = m.opening else { panic!() };
        assert_eq!((shifted.start_ms, shifted.end_ms), (window.start_ms + 500, window.end_ms + 500));
    }

    #[test]
    fn a_chord_under_a_voice_releases_before_the_next_hit() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6800, String::new());
        m.in_fade_end_ms = 1000;
        let b = TrackAnalysis { vocal_start_ms: 2900, vocal_end_ms: 45_000, ..TrackAnalysis::default() };
        let mut data = vec![22; Edge::LEVELS];
        data[..30].fill(60);
        assert!(lead::accent(&m, &Levels { start: 0, data: &data }, &b, room).is_none());
        data[35..40].fill(48);
        let head = Levels { start: 0, data: &data };
        let ride = lead::accent(&m, &head, &b, room).unwrap();
        assert_eq!(ride.approach.unwrap().end_ms, 6000);
        assert!(!ride.outgoing && (-4.0..0.0).contains(&ride.db));
        assert!(ride.window.end_ms <= 7000 && ride.window.end_ms > m.duration_ms);
        m.in_fade_end_ms = 12_000;
        m.duration_ms = 12_000;
        m.fade_curve = FadeCurve::SineSquared;
        assert!(lead::accent(&m, &head, &b, room).is_none());
    }

    #[test]
    fn a_soft_instrument_can_start_under_speech_without_lifting_it_over_the_last_word() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let a = TrackAnalysis {
            duration_ms: room.out_dur, silence_end_ms: 59_000, exit_ms: 40_000, vocal_end_ms: 54_800,
            lufs: -11.0, tail: Some(Edge { levels: vec![70; Edge::LEVELS], ..Edge::default() }),
            outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let mut head = Edge { levels: vec![36; Edge::LEVELS], ..Edge::default() };
        head.levels[..31].fill(68);
        let mut b = TrackAnalysis {
            duration_ms: room.in_dur, lufs: -15.0, vocal_start_ms: 6100, vocal_end_ms: 55_000,
            head: Some(head), ..TrackAnalysis::default()
        };
        let settings = AutoMixSettings::default();
        let p = quiet_coda(&a, &b, room, &settings).unwrap();
        let last = a.vocal_end_ms - p.out_start_ms;
        assert!(last >= 1500 && p.out_fade_start_ms >= last);
        assert!(matches!(p.opening, Some(Opening::Lead { window, .. }) if window.start_ms >= last));
        assert!(p.out_start_ms + 6200 <= a.silence_end_ms);
        assert!(p.out_start_ms + 6200 > a.vocal_end_ms + 1000 && p.reverb.is_none());
        b.vocal_start_ms = 1200;
        let p = quiet_coda(&a, &b, room, &settings).unwrap();
        assert!(p.out_start_ms >= a.vocal_end_ms);
    }

    #[test]
    fn a_spoken_coda_plays_dry_and_the_next_singer_comes_in_at_a_lower_level() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 6000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Some(Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() });
        let mut a = TrackAnalysis {
            duration_ms: room.out_dur, silence_end_ms: 59_000, exit_ms: 52_000, vocal_end_ms: 50_000,
            lufs: -13.0, tail: edge(68), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default()
        };
        let b = TrackAnalysis {
            duration_ms: room.in_dur, lufs: -12.0, vocal_start_ms: 200, vocal_end_ms: 45_000,
            head: edge(20), ..TrackAnalysis::default()
        };
        let mut s = crate::types::AutoMixSettings::default();
        let m = quiet_coda(&a, &b, room, &s).unwrap();
        assert!(m.out_start_ms > a.vocal_end_ms && m.reverb.is_none());
        assert!(m.in_start_ms <= b.vocal_start_ms && m.in_fade_end_ms <= 500);
        assert!(m.fader_ride.is_some_and(|r| !r.outgoing && r.db < 0.0));
        assert!((2600..=room.max_len).contains(&m.duration_ms));
        s.filter_effects = false;
        assert!(quiet_coda(&a, &b, room, &s).is_none());
        s.filter_effects = true;
        a.gap_ms = 10_000;
        assert!(quiet_coda(&a, &b, room, &s).is_none());
        a.gap_ms = 0;
        a.tail = edge(36);
        assert!(quiet_coda(&a, &b, room, &s).is_none());
    }

    #[test]
    fn moving_the_send_keeps_the_count_in_and_both_sides_of_the_ride_in_sync() {
        let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 4000, String::new());
        m.held_back = Some(crate::types::HeldBack { part: crate::types::Part::Drums, from_ms: 0, at_ms: 3000, db: -24.0 });
        m.in_fade_end_ms = 300;
        m.opening = Some(Opening::Pickup { lift_db: 12.0, end_ms: 1500 });
        m.fader_ride = Some(FaderRide {
            approach: Some(Window { start_ms: 1200, end_ms: 1600 }), window: Window { start_ms: 2200, end_ms: 3700 },
            outgoing: false, db: -6.0,
        });
        let mut early = m.clone();
        preroll(&mut early, 1000);
        assert_eq!(early.out_start_ms + early.held_back.unwrap().at_ms, 53_000);
        for at in [0.0, 500.0, 1400.0, 1500.0, 1800.0, 2600.0, 3800.0] {
            assert_eq!(deck_gains(&m)(at), deck_gains(&early)(at + 1000.0));
        }
    }

    #[test]
    fn wait_out_a_sustained_last_note_but_not_a_single_hit() {
        let mut edge = Edge { levels: vec![62; Edge::LEVELS], ..Edge::default() };
        edge.levels[199..206].fill(40);
        let mut a = TrackAnalysis { duration_ms: 60_000, silence_end_ms: 60_000, tail: Some(edge),
            vocal_end_ms: 40_000, ..TrackAnalysis::default() };
        assert_eq!(held_note(&a), Some(41_200));
        a.tail.as_mut().unwrap().levels[200..].fill(62);
        assert_eq!(held_note(&a), None);
    }

    #[test]
    fn lift_only_the_count_in_and_finish_before_the_first_loud_block() {
        let mut blocks = [24; 24];
        blocks[..11].fill(80);
        blocks[3] = 100;
        let head = Levels { start: 0, data: &blocks };
        assert_eq!(count_in(&head, 300, -13.0, true), Some((20.0, 1900)));
        assert_eq!(count_in(&head, 300, -13.0, false), None);
        assert_eq!(count_in(&head, 300, -44.0, true), None);
        // Hiss before a song, or a single click, is not a count-in.
        blocks[3] = 80;
        assert_eq!(count_in(&Levels { start: 0, data: &blocks }, 300, -13.0, true), None);
        blocks[3] = 100;
        blocks[11..].fill(80);
        blocks[11] = 54;
        assert_eq!(count_in(&Levels { start: 0, data: &blocks }, 300, -13.0, true), None);
    }

    #[test]
    fn keep_the_room_only_for_a_rest_with_an_answer() {
        let b = TrackAnalysis { duration_ms: 60_000, ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 54_000, 0, 6000, String::new());
        let mut blocks = [32; 60];
        blocks[30..].fill(62);
        ring_through_rest(&mut m, &b, &Levels { start: 0, data: &blocks });
        assert_eq!(m.room_tail_ms, 0);
        blocks[35..].fill(32);
        ring_through_rest(&mut m, &b, &Levels { start: 0, data: &blocks });
        assert!((1000..=1600).contains(&m.room_tail_ms));
        m.squeeze(4000);
        assert_eq!(m.room_tail_ms, 0);
    }

    #[test]
    fn start_a_beatless_pickup_on_a_note_but_never_over_a_last_word() {
        let mut tail = Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() };
        tail.levels[192..194].fill(32);
        let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { head: Some(Edge { levels: vec![80; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
        let start = last_note(&a, &b, 40_000, 0).unwrap();
        assert!((38_000..=38_400).contains(&start));
        a.vocal_end_ms = 39_000;
        assert_eq!(last_note(&a, &b, 40_000, 0), None);
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[..3].fill(32);
        assert_eq!(last_note(&a, &b, 40_000, 0), None);
    }

    #[test]
    fn prime_the_room_before_a_fading_chord_but_stay_inside_the_recording() {
        let mut tail = Edge { levels: vec![72; Edge::LEVELS], ..Edge::default() };
        tail.levels[190..195].fill(32);
        let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(tail), ..TrackAnalysis::default() };
        let b = TrackAnalysis { head: Some(Edge { levels: vec![32; Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default() };
        assert_eq!(stop_preroll(&a, &b, 40_000, 0), Some(2400));
        a.silence_start_ms = 38_000;
        assert_eq!(stop_preroll(&a, &b, 40_000, 0), None);
        a.silence_start_ms = 0;
        a.tail.as_mut().unwrap().levels.fill(32);
        assert_eq!(stop_preroll(&a, &b, 40_000, 0), None);
    }

    #[test]
    fn ease_the_band_coming_in_but_leave_a_final_outgoing_accent_alone() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let mut a = TrackAnalysis { duration_ms: 60_000, tail: Some(edge(64)), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { head: Some(edge(24)), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::FilterRide, 54_000, 0, 6000, String::new());
        m.in_fade_end_ms = 300;
        let ride = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let head = Levels { start: 0, data: &b.head.as_ref().unwrap().levels };
            ease_rise(&m, &head, &Levels::outro(a).unwrap(), -32.0, b)
        };
        let g = ride(&a, &b).unwrap();
        assert!(!g.outgoing && g.db < -6.0 && g.window.end_ms <= m.duration_ms);
        b.vocal_start_ms = 200;
        b.vocal_end_ms = 5000;
        assert_eq!(ride(&a, &b).unwrap().db, -5.5);
        a.tail.as_mut().unwrap().levels[270..275].fill(28);
        assert_eq!(ride(&a, &b), None);
        a.tail.as_mut().unwrap().levels.fill(64);
        b.head.as_mut().unwrap().levels.fill(64);
        assert_eq!(ride(&a, &b), None);
    }

    #[test]
    fn catch_the_note_before_a_filter_sweep_without_moving_the_music() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut levels = [40; Edge::LEVELS];
        levels[250..257].fill(72);
        let tail = Levels { start: 0, data: &levels };
        let a = TrackAnalysis::default();
        let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 10_000, String::new());
        m.out_fade_start_ms = 3000;
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 4000, len_ms: 1500, cut_hz: 180.0 });
        let initial = m.clone();
        assert!(!prime(&mut m, &tail, &a, Room { max_len: 10_800, ..room }));
        assert_eq!(m, initial);
        assert!(prime(&mut m, &tail, &a, room));
        assert!(m.out_start_ms < 50_000 && m.duration_ms <= room.max_len);
        assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_000);
        assert_eq!(m.out_start_ms + m.out_fade_start_ms, 53_000);
        assert_eq!(m.out_start_ms + m.bass_swap.unwrap().at_ms, 54_000);
        assert_eq!(m.out_start_ms + m.duration_ms, 60_000);
        assert_eq!(m.in_song_ms(m.duration_ms as f64), 10_000.0);
    }

    #[test]
    fn leave_a_quiet_pickup_alone_when_the_previous_chord_stops() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let tail = Levels { start: 0, data: &[24; Edge::LEVELS] };
        let mut levels = [32; Edge::LEVELS];
        levels[..6].fill(96);
        let head = Levels { start: 0, data: &levels };
        let mut m = super::super::blank(TransitionKind::ReverbWash, 59_000, 0, 3000, String::new());
        m.out_fade_end_ms = 300;
        m.in_fade_end_ms = 300;
        let original = m.clone();
        settle(&mut m, &head, &tail, -12.0, &TrackAnalysis::default(), room, false);
        assert_eq!(m, original);
    }

    #[test]
    fn a_wash_can_catch_the_chord_before_a_stop_without_delaying_the_next_song() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let mut levels = [40; Edge::LEVELS];
        let a = TrackAnalysis::default();
        let mut m = super::super::blank(TransitionKind::ReverbWash, 50_000, 0, 6000, String::new());
        m.in_delay_ms = 700;
        m.in_fade_start_ms = 700;
        assert!(!prime(&mut m, &Levels { start: 0, data: &levels }, &a, room));
        levels[252..].fill(76);
        assert!(prime(&mut m, &Levels { start: 0, data: &levels }, &a, room));
        assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_700);
        assert_eq!(m.out_start_ms + m.duration_ms, 56_000);
        assert_eq!(m.out_start_ms, 49_000);
    }

    #[test]
    fn avoid_stacking_a_returning_chord_on_the_opening_fader() {
        let mut m = super::super::blank(TransitionKind::FilterRide, 50_000, 0, 10_000, String::new());
        m.in_fade_end_ms = 2000;
        m.out_fade_start_ms = 3000;
        let mut levels = [48; Edge::LEVELS];
        levels[254..260].fill(72);
        assert!(returning_chord(&m, &Levels { start: 0, data: &levels }, -24.0).is_none());
        levels[260..265].fill(26);
        let ride = returning_chord(&m, &Levels { start: 0, data: &levels }, -24.0).unwrap();
        assert!(ride.outgoing && ride.window.end_ms < m.out_fade_start_ms);
        assert_eq!(ride.db, -4.0);
    }

    #[test]
    fn read_bass_at_the_handoff_on_the_incoming_clock() {
        let mut m = super::super::blank(TransitionKind::BeatMatched, 48_000, 3200, 12_000, String::new());
        m.in_delay_ms = 2000;
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 4200, len_ms: 1200, cut_hz: 180.0 });
        let mut b = TrackAnalysis::default();
        assert_eq!(bass_share(&m, &b), 0.75);
        let mut bass_percent = vec![0; Edge::LEVELS];
        bass_percent[30] = 90;
        bass_percent[31] = u8::MAX;
        b.head = Some(Edge { bass_percent, ..Edge::default() });
        assert_eq!(bass_share(&m, &b), 0.90);
        m.in_start_ms += 200;
        assert_eq!(bass_share(&m, &b), 0.75);
    }

    #[test]
    fn do_not_release_over_the_second_hit_of_a_broken_entrance() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let tail = Levels { start: 0, data: &[80; Edge::LEVELS] };
        let mut levels = [80; Edge::LEVELS];
        levels[42..47].fill(32);
        levels[52..].fill(36);
        let head = Levels { start: 0, data: &levels };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 48_000, 0, 12_000, String::new());
        m.in_fade_end_ms = 8400;
        settle(&mut m, &head, &tail, -40.0, &TrackAnalysis::default(), room, false);
        let ride = m.fader_ride.unwrap();
        assert_eq!(ride.approach.unwrap().end_ms, 8400);
        assert!(ride.window.start_ms > 10_400);
        assert!(ride.window.end_ms > m.duration_ms);
    }

    #[test]
    fn ease_a_boost_after_a_fade_without_burying_a_timed_first_word() {
        let tail = Levels { start: 0, data: &[80; Edge::LEVELS] };
        let head = Levels { start: 0, data: &[44; Edge::LEVELS] };
        let a = TrackAnalysis::default();
        let mut original = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 10_000, String::new());
        original.in_fade_end_ms = 300;
        original.in_gain_db = 8.0;
        let mut fade = original.clone();
        ease_entry(&mut fade, &tail, &head, &a, &TrackAnalysis::default());
        assert_eq!(fade.in_gain_db, 0.0);
        assert!(fade.in_fade_end_ms > 2000);
        let b = TrackAnalysis { vocals: vec![crate::types::VocalSpan { start_ms: 0, end_ms: 1000 }], vocal_end_ms: 1000, ..TrackAnalysis::default() };
        let mut sung = original.clone();
        ease_entry(&mut sung, &tail, &head, &a, &b);
        assert_eq!(sung, original);

        let mut cut = original;
        cut.in_gain_db = -9.0;
        ease_entry(&mut cut, &tail, &head, &a, &TrackAnalysis::default());
        assert_eq!(cut.in_fade_end_ms, 300);
    }

    #[test]
    fn catch_a_fading_last_note_without_moving_a_short_vocal_handoff() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let mut tail = Edge { levels: vec![28; Edge::LEVELS], ..Edge::default() };
        tail.levels[250..].fill(64);
        let a = TrackAnalysis { duration_ms: room.out_dur, vocal_end_ms: 50_000, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let head = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
        let b = TrackAnalysis { duration_ms: room.in_dur, lufs: -15.0, intro_bars: vec![BarProfile::default()], head: Some(head), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 750, String::new());
        support(&mut m, &a, &b, room);
        assert!(m.out_start_ms < a.vocal_end_ms && m.reverb.is_some_and(|r| r.fill_break));
        assert_eq!(m.out_start_ms + m.in_heard_ms(), a.vocal_end_ms);
        assert_eq!(m.out_start_ms + m.out_fade_end_ms, 50_750);
    }

    #[test]
    fn catch_the_note_before_two_coincident_rests_without_moving_the_pickup() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let mut tail = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        tail.levels[250..260].fill(72);
        let mut head = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        head.levels[..10].fill(80);
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(tail), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let b = TrackAnalysis { duration_ms: room.in_dur, head: Some(head), intro_bars: vec![BarProfile::default()], lufs: -12.0, ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 50_000, 0, 6000, String::new());
        m.in_fade_end_ms = 300;
        support(&mut m, &a, &b, room);
        assert!(m.out_start_ms < 50_000 && m.reverb.is_some_and(|r| r.fill_break && r.send.start_ms == 0));
        assert_eq!(m.out_start_ms + m.in_heard_ms(), 50_000);
        assert_eq!(m.out_start_ms + m.out_fade_end_ms, 56_000);
        assert!(m.duration_ms <= room.max_len);
    }

    #[test]
    fn keep_the_last_chord_under_a_delayed_pickup_until_the_band_arrives() {
        use crate::types::{BassSwap, MidDip, Tail};
        let mut m = super::super::blank(TransitionKind::MixRampFade, 40_000, 0, 10_000, String::new());
        m.in_delay_ms = 4000;
        m.out_fade_start_ms = 4000;
        m.out_fade_end_ms = 5600;
        m.out_tail = Some(Tail { db: -12.0, end_ms: 8000 });
        m.bass_swap = Some(BassSwap { at_ms: 3200, len_ms: 2000, cut_hz: 180.0 });
        m.mid_dip = Some(MidDip { window: Window { start_ms: 4000, end_ms: 5600 }, db: -6.0, hz: 1000.0, outgoing: true, incoming: true });
        let mut levels = [24; Edge::LEVELS];
        levels[..11].fill(80);
        let head = Levels { start: 0, data: &levels };
        hold_through_pickup(&mut m, &TrackAnalysis::default(), &TrackAnalysis::default(), &head, -13.0);
        assert!(m.out_fade_start_ms > 4000 && (6200..8000).contains(&m.out_fade_end_ms));
        assert_eq!(m.in_delay_ms, 4000);
        assert!(m.bass_swap.unwrap().at_ms > 4000);
        assert!(m.mid_dip.is_none());
    }

    #[test]
    fn let_a_last_beat_entrance_recover_without_extending_the_overlap() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let tail = Levels { start: 0, data: &[60; Edge::LEVELS] };
        let mut levels = [72; Edge::LEVELS];
        levels[58..].fill(24);
        let head = Levels { start: 0, data: &levels };
        let mut m = super::super::blank(TransitionKind::BeatlessBlend, 48_000, 0, 12_000, String::new());
        m.in_fade_end_ms = 8200;
        let mut short = m.clone();
        let b = TrackAnalysis::default();
        settle(&mut m, &head, &tail, -30.0, &b, room, false);
        let ride = m.fader_ride.unwrap();
        assert_eq!(ride.approach.unwrap().end_ms, 11_600);
        assert!(ride.window.start_ms <= 12_000 && (12_550..=14_800).contains(&ride.window.end_ms));
        assert_eq!((m.duration_ms, m.out_start_ms, m.in_start_ms), (12_000, 48_000, 0));
        settle(&mut short, &head, &tail, -30.0, &b, Room { in_dur: 12_000, ..room }, false);
        assert!(short.fader_ride.is_none());
    }

    #[test]
    fn a_long_pickup_can_use_room_after_the_reverb_has_decayed() {
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 12_000, slows: None, loose: false, line: None, over: None };
        let a = TrackAnalysis { duration_ms: 60_000, tail: Some(edge(24)), ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { head: Some(edge(24)), lufs: -12.0, ..TrackAnalysis::default() };
        b.head.as_mut().unwrap().levels[..41].fill(72);
        let mut m = super::super::blank(TransitionKind::ReverbWash, 53_000, 0, 7000, String::new());
        m.out_fade_start_ms = 1000;
        m.out_fade_end_ms = 1900;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 1800 }, decay_s: 4.5, wet_db: -8.0,
            low_cut_hz: 250.0, freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        lead_pickup(&mut m, &a, &b, room);
        assert_eq!(m.out_start_ms + m.in_delay_ms + 8200, 54_600);
        let send = m.reverb.unwrap().send;
        assert_eq!((m.out_start_ms + send.start_ms, m.out_start_ms + send.end_ms), (53_000, 54_800));
        assert!(send.end_ms + 2250 <= m.duration_ms && m.duration_ms <= room.max_len);
    }

    #[test]
    fn a_quiet_pickup_can_return_to_the_last_phrases_level() {
        let mut m = super::super::blank(TransitionKind::MixRampFade, 49_000, 0, 11_000, String::new());
        m.out_fade_start_ms = 6000;
        m.in_fade_end_ms = 6000;
        let mut end = [32; Edge::LEVELS];
        end[275..].fill(80);
        let tail = Levels { start: 0, data: &end };
        let hit = |db| {
            let mut start = [80; Edge::LEVELS];
            start[35..].fill(db);
            let head = Levels { start: 0, data: &start };
            late_rise(&m, &head, &tail, -16.0, 0.0)
        };
        assert!(hit(34).is_none());
        assert!(hit(12).is_some());
    }

    #[test]
    fn catch_a_late_band_entrance_and_respect_the_time_left_to_recover() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 9000, slows: None, loose: false, line: None, over: None };
        let tail = Levels { start: 0, data: &[60; Edge::LEVELS] };
        let mut levels = [64; Edge::LEVELS];
        levels[25..].fill(24);
        let head = Levels { start: 0, data: &levels };
        let b = TrackAnalysis::default();
        let mut m = super::super::blank(TransitionKind::BeatlessBlend, 54_000, 0, 6000, String::new());
        m.in_fade_end_ms = 2200;
        let mut fixed = m.clone();
        settle(&mut m, &head, &tail, -30.0, &b, room, false);
        let ride = m.fader_ride.unwrap();
        assert_eq!(ride.approach.unwrap().end_ms, 5000);
        assert!(ride.db < -5.5 && ride.window.start_ms > 5000);
        assert!(ride.window.end_ms <= m.duration_ms && m.duration_ms <= room.max_len);
        assert_eq!(m.out_held_ms(), 6000.0);
        settle(&mut fixed, &head, &tail, -30.0, &b, room, true);
        assert_eq!(fixed.duration_ms, 6000);
        let cut = fixed.fader_ride.unwrap();
        assert!(cut.db > ride.db && cut.window.end_ms <= 6000);
    }

    #[test]
    fn a_long_beat_matched_build_should_not_stack_two_rises() {
        let tail = Levels { start: 0, data: &[64; Edge::LEVELS] };
        let head = Levels { start: 0, data: &[24; Edge::LEVELS] };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 54_000, 0, 6000, String::new());
        m.in_fade_end_ms = 3000;
        assert_eq!(ease_rise(&m, &head, &tail, -32.0, &TrackAnalysis::default()), None);
        m.in_fade_end_ms = 300;
        assert!(ease_rise(&m, &head, &tail, -32.0, &TrackAnalysis::default()).is_some());
    }

    #[test]
    fn a_quiet_pickup_before_the_first_word_needs_more_decay_than_a_loud_one() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let edge = Edge { levels: vec![24; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis {
            duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge),
            vocal_start_ms: 1500, vocal_end_ms: 5000, ..TrackAnalysis::default()
        };
        let mut wash = super::super::blank(TransitionKind::ReverbWash, 57_000, 0, 3000, String::new());
        wash.in_delay_ms = 500;
        wash.in_fade_start_ms = 500;
        wash.in_fade_end_ms = 800;
        wash.out_fade_start_ms = 500;
        wash.out_fade_end_ms = 1000;
        wash.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 1000 }, decay_s: 1.8, wet_db: -10.0, low_cut_hz: 250.0,
            freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
        });
        let mut busy = wash.clone();
        support(&mut busy, &a, &b, room);
        assert_eq!(busy.reverb.unwrap().decay_s, 1.8);
        b.head.as_mut().unwrap().levels[..9].fill(80);
        support(&mut wash, &a, &b, room);
        assert!(wash.reverb.unwrap().decay_s >= 4.0);
        assert_eq!((wash.in_delay_ms, wash.in_fade_end_ms, wash.duration_ms), (500, 800, 3000));
    }

    #[test]
    fn ease_a_loud_entry_after_a_solo_but_keep_the_first_word() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(80)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -12.0, intro_bars: vec![BarProfile::default()], head: Some(edge(24)), ..TrackAnalysis::default() };
        let mut original = super::super::blank(TransitionKind::ReverbWash, 56_000, 0, 4000, String::new());
        original.in_fade_end_ms = 300;
        let mut m = original.clone();
        support(&mut m, &a, &b, room);
        assert!(m.in_fade_end_ms >= 1800);
        assert_eq!(m.fade_curve, FadeCurve::SineSquared);
        assert_eq!((m.out_start_ms, m.in_start_ms), (56_000, 0));

        b.vocal_start_ms = 400;
        b.vocal_end_ms = 5000;
        let mut voice = original.clone();
        support(&mut voice, &a, &b, room);
        assert_eq!(voice.in_fade_end_ms, original.in_fade_end_ms);
        assert_eq!(voice.fade_curve, original.fade_curve);
    }

    #[test]
    fn give_a_held_last_note_time_to_fall_into_a_quiet_intro() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(20)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let b = TrackAnalysis { duration_ms: room.in_dur, lufs: -32.0, intro_bars: vec![BarProfile::default()], head: Some(edge(64)), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::MixRampFade, 56_000, 0, 4000, String::new());
        m.out_fade_start_ms = 3700;
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 4000 }, decay_s: 6.0, wet_db: 0.0, freeze_ms: 0, fill_break: true,
            low_cut_hz: 250.0, phrase_db: None, landing_db: None,
        });
        let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..m.clone() };
        support(&mut m, &a, &b, room);
        assert!(m.duration_ms >= 6000 && m.duration_ms <= room.max_len);
        assert_eq!(m.out_held_ms(), 4000.0);
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (3700, 4000));
        assert_eq!(m.reverb.unwrap().landing_db, Some(-32.0));
        let mut sung = locked.clone();
        support(&mut locked, &a, &b, room);
        assert_eq!(locked.duration_ms, 4000);
        assert!(locked.fader_ride.unwrap().outgoing);

        let line = crate::types::VocalSpan { start_ms: 57_000, end_ms: 59_700 };
        let singer = TrackAnalysis { vocal_start_ms: line.start_ms, vocal_end_ms: line.end_ms, vocals: vec![line], ..a };
        support(&mut sung, &singer, &b, room);
        assert_eq!(sung.fader_ride, None, "preserve the timed last line");
        assert_eq!(sung.out_fade_start_ms, 3700);
        assert!(sung.reverb.unwrap().fill_break);
    }

    #[test]
    fn let_a_pickup_ring_through_a_second_rest_before_releasing_the_return() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 9000, slows: None, loose: false, line: None, over: None };
        let edge = |level| Edge { levels: vec![level; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge(32)), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -20.0, intro_bars: vec![BarProfile::default()], head: Some(edge(40)), ..TrackAnalysis::default() };
        b.head.as_mut().unwrap().levels[32..38].fill(120);
        let mut m = super::super::blank(TransitionKind::ReverbWash, 54_000, 0, 6000, String::new());
        m.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 5000 }, decay_s: 6.0, wet_db: 0.0, freeze_ms: 0, fill_break: true,
            low_cut_hz: 250.0, phrase_db: None, landing_db: None,
        });
        m.out_fade_end_ms = 4800;
        m.in_fade_end_ms = 1000;
        support(&mut m, &a, &b, room);
        assert!(m.duration_ms >= 8000 && m.duration_ms <= room.max_len, "{}", m.duration_ms);
        assert_eq!(m.out_held_ms(), 4800.0);
        assert_eq!(m.reverb.unwrap().send.end_ms, 5000);
    }

    #[test]
    fn wait_for_the_band_after_a_pickup_without_moving_either_cue() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 8000, slows: None, loose: false, line: None, over: None };
        let edge = Edge { levels: vec![30; Edge::LEVELS], ..Edge::default() };
        let a = TrackAnalysis { duration_ms: room.out_dur, tail: Some(edge.clone()), outro_bars: vec![BarProfile::default()], ..TrackAnalysis::default() };
        let mut b = TrackAnalysis { duration_ms: room.in_dur, lufs: -15.0, intro_bars: vec![BarProfile::default()], head: Some(edge), ..TrackAnalysis::default() };
        let original = super::super::blank(TransitionKind::MixRampFade, 54_000, 0, 6000, String::new());
        let mut m = original.clone();
        support(&mut m, &a, &b, room);
        assert_eq!(m, original, "two steady decks need no fill");

        let levels = &mut b.head.as_mut().unwrap().levels;
        levels[25..35].fill(120);
        levels[30] = 30; // One hit at 6 s, then another rest until 7 s.
        support(&mut m, &a, &b, room);
        // The first window containing the downbeat starts at 6.8 s.
        assert!((7500..=7800).contains(&m.duration_ms));
        assert_eq!(m.out_held_ms(), original.out_held_ms());
        assert_eq!((m.out_start_ms, m.in_start_ms), (54_000, 0));
        assert_eq!((m.out_fade_end_ms, m.in_fade_end_ms), (6000, 6000));
        assert!(m.reverb.unwrap().fill_break);

        let mut limited = original.clone();
        support(&mut limited, &a, &b, Room { max_len: 6500, ..room });
        assert!(limited.duration_ms <= 6500);
        let mut locked = TransitionPlan { kind: TransitionKind::BeatMatched, ..original };
        support(&mut locked, &a, &b, room);
        assert_eq!(locked.duration_ms, 6000);
    }

    /// A mix of 20 s on one beat, the bass changing hands at 12 s, of an old song whose middle and highs are at `old` (half
    /// dB under full scale) with a next one at `new`.
    fn under(old: u8, new: u8) -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        let edge = |l: u8| Some(Edge { levels: vec![l; Edge::LEVELS], mids: vec![l; Edge::LEVELS], highs: vec![l; Edge::LEVELS], ..Edge::default() });
        let song = |l| TrackAnalysis { duration_ms: 60_000, head: edge(l), tail: edge(l), ..TrackAnalysis::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 40_000, 0, 20_000, String::new());
        (m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (500, 14_000, 20_000);
        m.bass_swap = Some(crate::types::BassSwap { at_ms: 12_000, len_ms: 500, cut_hz: 180.0 });
        (m, song(old), song(new))
    }

    #[test]
    fn let_a_shout_ring_before_the_first_exposed_word() {
        use crate::types::{Beat, Sweep, VocalSpan};
        let (mut m, mut a, mut b) = under(28, 36);
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
        (a.vocal_end_ms, a.silence_end_ms, a.stop_ms) = (55_900, 58_000, 56_200);
        (b.vocal_start_ms, b.vocal_end_ms) = (2_200, 46_000);
        let beats = |at: i64| (0..35).map(|i| Beat { at_ms: at + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        a.outro_beats = beats(40_000);
        b.intro_beats = beats(0);
        a.tail.as_mut().unwrap().parts = sung_parts(228..281);
        let head = b.head.as_mut().unwrap();
        head.parts = sung_parts(11..120);
        head.parts[..2 * Edge::LEVELS].fill(140);
        head.levels[..11].fill(84);
        m.duration_ms = 16_000;
        m.out_fade_start_ms = 15_700;
        m.out_fade_end_ms = 16_000;
        m.bass_swap = Some(BassSwap { at_ms: 14_000, len_ms: 2_000, cut_hz: 180.0 });
        m.low_pass = Some(Sweep { start_ms: 15_000, end_ms: 16_000, from_hz: 18_000.0, to_hz: 6_000.0 });
        m.vocal_duck = Some(VocalDuck { until_ms: 16_000, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
        let play = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut q = m.clone();
            finish_response(&mut q, a, b, room);
            q
        };
        // The first line is already gone by the time the fader opens.
        (m.in_fade_start_ms, m.in_fade_end_ms) = (12_000, 14_000);
        let q = play(&m, &a, &b);
        assert!(q.wall_of_in_song(2_200.0) >= 16_200.0);
        assert!(q.out_fade_end_ms >= 16_200 && q.reverb.is_some() && q.vocal_duck.is_none());
        assert_eq!(q.in_start_ms, m.in_start_ms);
        assert_eq!(q.bass_swap, m.bass_swap);

        // A timed line can end before the recorded vowel. A single
        // extra bar would still put the new voice under the old one.
        a.stop_ms = 0;
        a.vocals.push(VocalSpan { start_ms: 48_000, end_ms: 55_900 });
        a.tail.as_mut().unwrap().parts = sung_parts(228..284);
        b.vocal_start_ms = 10_000;
        b.head.as_mut().unwrap().parts = sung_parts(50..120);
        b.head.as_mut().unwrap().parts[..2 * Edge::LEVELS].fill(140);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (4_000, 4_000, 9_000);
        let q = play(&m, &a, &b);
        assert_eq!(q.in_delay_ms, 8_000);
        assert!(q.out_fade_end_ms >= 16_800 && q.reverb.is_some());
        b.head.as_mut().unwrap().parts[..55].fill(20);
        assert_eq!(play(&m, &a, &b), m, "leave a locked drum beat alone");
    }

    #[test]
    fn trade_drums_at_the_band_entrance_before_the_refrain_fades() {
        use crate::types::{Sweep, Tail};
        let (mut m, mut a, mut b) = under(28, 54);
        (a.bpm, b.bpm, b.lufs) = (120.0, 120.0, -14.0);
        (a.exit_ms, a.vocal_end_ms, a.silence_end_ms) = (55_000, 56_000, 60_000);
        a.tail.as_mut().unwrap().levels[285..].fill(64);
        b.intro_end_ms = 12_500;
        let window = Window { start_ms: 10_000, end_ms: 12_500 };
        m.fader_ride = Some(FaderRide { window, db: 4.0, outgoing: false, approach: None });
        m.low_pass = Some(Sweep { start_ms: 12_000, end_ms: 18_000, from_hz: 18_000.0, to_hz: 800.0 });
        m.out_tail = Some(Tail { db: -9.0, end_ms: 20_000 });
        m.out_eq = Some(DeckEq::default());
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let mut late = m.clone();
        late.out_start_ms += 4_000;
        b.head.as_mut().unwrap().levels[63..68].fill(28);
        assert_eq!(late_band(&late, &a, &b), 0.0, "one crash is not a section change");
        b.head.as_mut().unwrap().levels[68..].fill(28);
        assert!(late_band(&late, &a, &b) > 0.5);
        assert_eq!(late_band(&m, &a, &b), 0.0);
        let before = m.clone();
        b.vocal_start_ms = 12_800;
        b.vocal_end_ms = 50_000;
        finish_response(&mut m, &a, &b, room);
        assert_eq!(m.low_pass, before.low_pass, "leave a sung opening alone");
        b.vocal_start_ms = 24_000;
        finish_response(&mut m, &a, &b, room);
        assert_eq!((m.out_fade_start_ms, m.out_fade_end_ms), (14_000, 16_500));
        assert!(m.out_tail.is_none() && m.low_pass.is_none());
        assert_eq!(m.bass_swap, before.bass_swap);
        assert_eq!(m.in_song_ms(12_500.0), before.in_song_ms(12_500.0));
    }

    #[test]
    fn a_loud_next_song_comes_in_from_under_a_quiet_one() {
        let (mut m, a, b) = under(48, 28);
        let loud = rises_db(&m, &a, &b);
        assert!(loud > 5.0 && !RunUp::of(&m, &a, &b, false).unwrap().hear(&m).under, "{loud}");
        come_under(&mut m, &a, &b);
        assert!(m.in_fade_end_ms >= 6_000 && m.fader_ride.is_some_and(|r| r.db < 0.0 && !r.outgoing), "{:?}", m.fader_ride);
        assert!(m.fader_ride.unwrap().db >= UNDER_MOST_DB - 1.0, "never gone");
        assert!(m.highs_in.is_some_and(|h| h.db < 0.0 && h.at_ms + h.len_ms == 12_000), "its highs are back as it takes over");
        let left = rises_db(&m, &a, &b);
        assert!(left < loud - 3.0, "{left} dB of {loud}");
    }

    #[test]
    fn a_verse_can_rise_after_the_last_word_during_the_run_up() {
        let (mut m, mut a, mut b) = under(28, 24);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -12.0);
        a.vocal_end_ms = 41_300;
        a.outro_bars = (0..6).map(|i| BarProfile {
            start_ms: 40_000 + i * 2_000, voice: if i == 0 || i == 5 { 0.7 } else { 0.0 }, ..BarProfile::default()
        }).collect();
        (b.vocal_start_ms, b.vocal_end_ms) = (1_500, 48_000);
        let mut parts = vec![180; 4 * Edge::LEVELS];
        parts[3 * Edge::LEVELS + 7..].fill(28);
        b.head.as_mut().unwrap().parts = parts;
        m.fade_curve = FadeCurve::SineSquared;
        m.in_fade_end_ms = 6_000;
        m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_000, db: -7.0, hz: 1000.0 });
        assert!(under_fader(&m, &b, false) > 9.0, "the mid cut keeps the singer down past the fade");
        let mut clear = m.clone();
        verse_over_beat(&mut clear, &a, &b);
        assert_eq!(clear.in_fade_end_ms, b.vocal_start_ms);
        assert!(clear.vocal_duck.is_none() && clear.out_eq.is_some());
        assert_eq!(under_fader(&clear, &b, false), 0.0);
        m.vocal_duck = None;
        assert!((1.6..2.0).contains(&under_fader(&m, &b, false)), "the fader alone still costs words");
        assert!(!room_for_verse(&m, &a, &b, 1_000.0, 10_500.0), "the previous singer is still there");
        a.outro_bars[2].voice = 0.5;
        assert!(!room_for_verse(&m, &a, &b, 1_500.0, 10_500.0), "another line in the middle");
        a.outro_bars.clear();
        assert!(!room_for_verse(&m, &a, &b, 1_500.0, 10_500.0), "missing bars give no evidence of a rest");
    }

    #[test]
    fn move_the_pickup_by_whole_bars_when_the_riser_would_bury_the_line_after_the_drop() {
        use super::super::warp;
        use crate::types::{Beat, NoiseSweep, Sweep};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
        let beats = |at: i64| (0i64..=40).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.outro_beats = beats(40_000);
        b.intro_beats = beats(0);
        a.tail.as_mut().unwrap().parts = sung_parts(200..210);
        b.head.as_mut().unwrap().parts = sung_parts(38..120);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (7_800, 40_000, 8_000);
        m.in_fade_end_ms = 4_000;
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        m.fader_ride = Some(FaderRide {
            window: Window { start_ms: 8_500, end_ms: 11_500 }, db: -9.0, outgoing: false, approach: None,
        });
        let window = Window { start_ms: 4_000, end_ms: 8_000 };
        m.high_pass = Some(Sweep { start_ms: 4_000, end_ms: 8_000, from_hz: 40.0, to_hz: 300.0 });
        m.low_pass = Some(Sweep { start_ms: 8_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut q = m.clone();
            clear_riser(&mut q, a, b, a.duration_ms, DJ_DRIFT_LIMIT);
            q
        };
        let q = play(&a, &b);
        assert_eq!(q.in_delay_ms, 4_000);
        assert_eq!(q.in_delay_ms + b.drop_ms, 12_000);
        assert_eq!(q.bass_swap, m.bass_swap);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        assert!(q.fader_ride.is_none() && q.noise.is_none());
        a.vocal_end_ms = 52_500;
        assert_eq!(play(&a, &b), m, "the old singer has another line");
        a.vocal_end_ms = 0;
        for x in &mut b.intro_beats { x.at_ms += 140; }
        assert_eq!(play(&a, &b), m, "the new pickup falls off the old beat");
    }

    #[test]
    fn replay_the_riff_when_a_tempo_change_would_hide_the_first_line() {
        use super::super::{ear, warp};
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 2_000, 8_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(195..226);
        b.head.as_mut().unwrap().parts = sung_parts(10..110);
        (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a, &b).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms), (0, 6_000));
        assert_eq!(q.wall_of_in_song(b.vocal_start_ms as f64), 8_000.0);
        assert!(q.in_fade_end_ms <= 8_000 && q.out_eq.is_some());
        assert_eq!((q.out_glide, q.bass_swap), (m.out_glide, m.bass_swap));
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        b.head.as_mut().unwrap().parts = sung_parts(10..13);
        assert!(play(&a, &b).is_none(), "a short tag");
        b.head.as_mut().unwrap().parts = sung_parts(10..110);
        a.tail.as_mut().unwrap().parts = sung_parts(200..298);
        assert!(play(&a, &b).is_none(), "another singer still leads");
        a.tail.as_mut().unwrap().parts = sung_parts(195..226);
        b.intro_beats.clear();
        assert!(play(&a, &b).is_none(), "no measured beat to follow");
    }

    #[test]
    fn answer_the_last_two_hits_without_losing_the_first_word_to_a_hold() {
        use super::super::ear;
        use crate::types::Beat;
        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
        (m.in_start_ms, m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (1_200, 2_000, 4_000, 8_000);
        m.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 2_000, cut_hz: 180.0 });
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 6_500, db: -60.0 });
        a.outro_beats = (-2..=7).map(|i| Beat { at_ms: 40_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=40).map(|i| Beat { at_ms: 200 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(165..205);
        b.head.as_mut().unwrap().parts = sung_parts(8..100);
        (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (100, 1_580, 58_000);
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.held_back), (100, 2_900, None));
        assert!(q.in_fade_end_ms as f64 <= q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64));
        assert!(q.bass_swap.unwrap().at_ms >= q.in_delay_ms);
        a.outro_beats.last_mut().unwrap().at_ms += 150;
        assert!(play(&a).is_none(), "a slowing drummer would flam against the new pickup");
    }

    #[test]
    fn let_a_drumless_line_clear_the_returning_kit() {
        let (mut m, mut a, mut b) = under(28, 34);
        (a.bpm, b.bpm, b.intro_bpm) = (120.0, 120.0, 120.0);
        (a.lufs, b.lufs) = (-14.0, -14.0);
        a.tail.as_mut().unwrap().parts = sung_parts(200..220);
        a.tail.as_mut().unwrap().parts[235..260].fill(26);
        a.tail.as_mut().unwrap().parts[Edge::LEVELS + 235..Edge::LEVELS + 260].fill(28);
        (b.vocal_start_ms, b.vocal_end_ms) = (5_000, 30_000);
        b.head.as_mut().unwrap().parts = sung_parts(25..120);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(120);
        m.in_fade_end_ms = 6_000;
        m.out_unsung_from_ms = Some(44_000);
        let play = |m: &TransitionPlan, b: &TrackAnalysis| {
            opening_line(m, &a, b, &super::super::ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT)
        };
        let q = play(&m, &b).unwrap();
        assert!(q.in_fade_end_ms < b.vocal_start_ms);
        assert!(q.fader_ride.unwrap().db > 0.0 && q.out_eq.unwrap().mid.unwrap().db < 0.0);
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.bass_swap));
        assert!(q.out_eq.unwrap().low.is_none());
        let mut long = m.clone();
        long.bass_swap.as_mut().unwrap().at_ms = 22_000;
        (long.out_fade_start_ms, long.out_fade_end_ms, long.duration_ms) = (22_500, 25_000, 25_000);
        let q = play(&long, &b).unwrap();
        assert!(q.out_eq.unwrap().low.unwrap().db < 0.0);
        assert_eq!(q.fader_ride.unwrap().window.end_ms, q.bass_swap.unwrap().at_ms);
        m.out_unsung_from_ms = Some(46_000);
        assert!(play(&m, &b).is_none(), "the previous singer still needs the space");
        m.out_unsung_from_ms = Some(44_000);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(25);
        assert!(play(&m, &b).is_none(), "the new band is already loud");
    }

    #[test]
    fn play_the_first_line_at_full_level_when_only_the_backing_is_left() {
        use super::super::{ear, warp};
        use crate::types::Beat;
        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
        (m.in_start_ms, m.in_fade_end_ms) = (1_500, 6_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        a.outro_beats = (0..=40).map(|i| Beat { at_ms: 40_000 + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(200..300);
        a.vocal_end_ms = 60_000;
        b.head.as_mut().unwrap().parts = sung_parts(10..120);
        (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
        let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
        assert!(play(&m).is_none());
        m.out_unsung_from_ms = Some(42_000);
        let q = play(&m).unwrap();
        let line = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64);
        assert!(line >= q.in_fade_end_ms as f64 && !q.out_sung(line));
        assert!(q.fader_ride.is_none_or(|r| r.db >= -3.0));
        assert_eq!((q.bass_swap, q.out_unsung_from_ms), (m.bass_swap, m.out_unsung_from_ms));
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

        // When the band plays on alone, a riser can make room for a
        // full entrance on the original clock. A tail can prevent that.
        use crate::types::{NoiseSweep, Sweep, Tail};
        a.vocal_end_ms = 38_000;
        a.silence_end_ms = 60_000;
        a.tail.as_mut().unwrap().parts = sung_parts(0..0);
        m.out_unsung_from_ms = None;
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        m.low_pass = Some(Sweep { start_ms: 10_000, end_ms: 16_000, from_hz: 18_000.0, to_hz: 900.0 });
        m.high_pass = Some(Sweep { start_ms: 8_000, end_ms: 12_000, from_hz: 40.0, to_hz: 300.0 });
        let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
        assert!(play(&m).is_none());
        m.out_tail = Some(Tail { db: -9.0, end_ms: 20_000 });
        let q = play(&m).unwrap();
        assert!(q.in_delay_ms > 0 && q.noise.is_none());
        assert!(q.fader_ride.is_none_or(|r| r.db >= -3.0));
    }

    fn steady_pair() -> (TransitionPlan, TrackAnalysis, TrackAnalysis) {
        use crate::types::Beat;
        let (m, mut a, mut b) = under(28, 28);
        let grid = |from: i64| (0..=40).map(|i| Beat { at_ms: from + 500 * i, sure: true, downbeat: i % 4 == 0 }).collect();
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120.0, 120.0, 120.0, -14.0, -14.0);
        a.outro_beats = grid(40_000);
        b.intro_beats = grid(0);
        (m, a, b)
    }

    #[test]
    fn let_the_guitar_intro_open_the_fader_before_the_first_word() {
        use super::super::{ear, warp};
        use crate::types::{Glide, VocalSpan};
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(0..120);
        a.vocal_end_ms = 24_000;
        b.head.as_mut().unwrap().parts = sung_parts(31..120);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_200, 30_000, 18_000);
        b.vocals.push(VocalSpan { start_ms: 6_200, end_ms: 24_000 });
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 4_000 }, to: 1.0 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 4_000, 4_000, 10_000);
        m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
        let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&m, &b).expect("a verse was buried under an instrumental ending");
        assert!(q.in_start_ms < m.in_start_ms && q.vocal_duck.is_none());
        assert_eq!(q.bass_swap, m.bass_swap);
        let line = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64).round() as i64;
        assert!(q.in_fade_end_ms <= line);
        assert_eq!(q.out_eq.unwrap().mid.unwrap().window.end_ms, line);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_500.0));
        // A shorter handoff can already release the old band on the
        // bass change. Keep that opening instead of extending the solo.
        let mut shorter = m.clone();
        let window = Window { start_ms: 9_000, end_ms: 12_000 };
        shorter.noise = Some(crate::types::NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        shorter.fader_ride = Some(crate::types::FaderRide { window, db: -9.0, outgoing: false, approach: None });
        shorter.high_pass = Some(crate::types::Sweep { start_ms: 9_000, end_ms: 12_000, from_hz: 40.0, to_hz: 300.0 });
        shorter.low_pass = Some(super::super::low_pass(12_500, 20_000, 800.0));
        assert!(play(&shorter, &b).is_none());
        open_verse(&mut shorter, &a, &b, a.duration_ms);
        assert!(shorter.in_fade_end_ms <= 4_200 && shorter.out_fade_end_ms == 12_500);
        m.in_fade_end_ms = 4_100;
        assert!(play(&m, &b).is_none(), "the fader is already up");
        m.in_fade_end_ms = 10_000;
        b.head.as_mut().unwrap().parts = sung_parts(1..120);
        assert!(play(&m, &b).is_none(), "no instrumental lead-in");
    }

    #[test]
    fn leave_a_live_ending_before_the_drums_pull_away() {
        use super::super::{ear, warp};
        use crate::types::{Glide, Tail, VocalSpan};
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(0..120);
        (a.vocal_end_ms, a.exit_ms, a.silence_end_ms) = (24_000, 56_000, 60_000);
        for beat in &mut a.outro_beats {
            if beat.at_ms > a.exit_ms { beat.at_ms += (beat.at_ms - a.exit_ms) / 6; }
        }
        b.head.as_mut().unwrap().parts = sung_parts(31..120);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_200, 30_000, 18_000);
        b.vocals.push(VocalSpan { start_ms: 6_200, end_ms: 24_000 });
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 4_000 }, to: 1.0 });
        m.out_tail = Some(Tail { db: -12.0, end_ms: 20_000 });
        m.out_fade_end_ms = 19_000;
        m.low_pass = Some(super::super::low_pass(14_000, 19_000, 800.0));
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 4_000, 4_000, 10_000);
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).expect("a full verse over the beats that still line up");
        assert_eq!(q.out_start_ms + q.out_fade_end_ms, a.exit_ms);
        assert!(q.out_tail.is_none() && q.low_pass.unwrap().end_ms == q.duration_ms);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_500.0));
        a.exit_ms = 0;
        assert!(play(&a).is_none(), "no measured exit before the slowdown");
    }

    #[test]
    fn place_an_immediate_chorus_on_the_downbeat_after_the_last_line() {
        use super::super::{ear, warp};
        use crate::types::VocalSpan;
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(240..258);
        a.vocal_end_ms = 51_600;
        a.vocals.push(VocalSpan { start_ms: 48_000, end_ms: 51_600 });
        b.intro_beats.remove(0); // Three pickup beats before the first downbeat.
        b.head.as_mut().unwrap().parts = sung_parts(12..120);
        (b.vocal_start_ms, b.vocal_end_ms) = (2_400, 30_000);
        b.vocals.push(VocalSpan { start_ms: 2_400, end_ms: 21_000 });
        (m.in_start_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000, 6_000);
        m.bass_swap = Some(BassSwap { at_ms: 6_000, len_ms: 2_000, cut_hz: 180.0 });
        // The original curve steered around hits in another part of the recording.
        m.in_rates = [(0.0, 1.0), (9_000.0, 1.0), (13_000.0, 1.03), (16_000.0, 1.04), (20_000.0, 1.0)]
            .map(|(at_ms, speed)| crate::types::Rate { at_ms, speed }).to_vec();
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a, &b).expect("keep the first bar of the chorus");
        let enters = q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64);
        assert!((11_600.0..13_000.0).contains(&enters));
        assert!(q.in_fade_end_ms as f64 <= enters && q.out_fade_end_ms >= 11_600);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        a.outro_beats.retain(|beat| beat.at_ms < a.vocal_end_ms);
        assert!(play(&a, &b).is_none(), "no recorded downbeat to land on");
    }

    #[test]
    fn let_a_drumless_verse_in_before_the_kick_without_moving_the_drop() {
        use super::super::ear;
        use crate::types::{Glide, Tail};
        let (mut m, mut a, mut b) = steady_pair();
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        m.out_unsung_from_ms = Some(44_200);
        m.out_tail = Some(Tail { db: -12.0, end_ms: 20_000 });
        m.out_fade_end_ms = 16_000;
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 8_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        a.vocal_end_ms = 55_000;
        a.tail.as_mut().unwrap().parts = sung_parts(200..213);
        a.tail.as_mut().unwrap().parts[255..Edge::LEVELS].fill(160);
        b.head.as_mut().unwrap().parts = sung_parts(10..120);
        b.head.as_mut().unwrap().parts[..50].fill(160);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (2_000, 30_000, 10_000);
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.out_glide, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.out_glide, m.bass_swap));
        assert!(q.in_fade_end_ms < q.wall_of_in_song(b.vocal_start_ms as f64) as i64);
        assert!(q.fader_ride.is_none() && q.out_eq.unwrap().mid.unwrap().db < 0.0);
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 216..].fill(22);
        assert!(play(&a).is_none(), "the old singer is still audible");
    }

    #[test]
    fn let_the_riff_lead_into_a_sung_drop_after_the_last_drum() {
        use super::super::{ear, warp};
        use crate::types::{Glide, Sweep};
        let (mut m, mut a, mut b) = steady_pair();
        a.exit_ms = 52_000;
        a.vocal_end_ms = a.exit_ms;
        a.outro_beats.truncate(25);
        let mut tail = sung_parts(195..260);
        tail[260..Edge::LEVELS].fill(160);
        a.tail.as_mut().unwrap().parts = tail;
        (b.intro_end_ms, b.vocal_start_ms, b.drop_ms, b.vocal_end_ms) = (2_000, 10_000, 10_000, 38_000);
        b.head.as_mut().unwrap().parts = sung_parts(50..120);
        (m.in_start_ms, m.in_delay_ms) = (6_000, 8_000);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 11_800);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 8_000 }, to: 1.0 });
        m.low_pass = Some(Sweep { start_ms: 12_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 11_500, at_ms: 12_900, db: -60.0 });
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a, &b).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms), (2_000, 8_000));
        assert!(q.held_back.is_none() && q.out_fade_end_ms == 16_000);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        b.intro_end_ms += 300;
        assert!(play(&a, &b).is_none(), "the pickup is off the shared beat");
        b.intro_end_ms -= 300;
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(24);
        assert!(play(&a, &b).is_none(), "the old kit keeps playing");
    }

    #[test]
    fn ease_the_band_off_a_stop_under_the_first_line_but_keep_the_last_word() {
        let mut a = TrackAnalysis {
            duration_ms: 60_000, bpm: 120.0, stop_ms: 56_200, mixramp_end_ms: 59_000,
            vocal_end_ms: 54_100, ..Default::default()
        };
        let mut b = TrackAnalysis { vocal_start_ms: 3_100, vocal_end_ms: 45_000, ..Default::default() };
        let mut m = super::super::blank(TransitionKind::BeatMatched, 52_000, 0, 8_000, String::new());
        m.in_delay_ms = 2_000;
        (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
        (m.out_fade_start_ms, m.out_fade_end_ms) = (4_050, 4_200);
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 200, cut_hz: 180.0 });
        let mut next = m.clone();
        open_verse(&mut next, &a, &b, a.duration_ms);
        assert_eq!(next.out_fade_start_ms, 3_450);
        assert_eq!(next.reverb.unwrap().send, Window { start_ms: 2_200, end_ms: 4_200 });
        assert_eq!(next.out_held_ms(), m.out_held_ms());
        assert_eq!(next.in_song_ms(8_000.0), m.in_song_ms(8_000.0));
        assert_eq!(next.bass_swap, m.bass_swap);

        // A later first line leaves the stop in the clear.
        b.vocal_start_ms = 5_000;
        let mut dry = m.clone();
        open_verse(&mut dry, &a, &b, a.duration_ms);
        assert_eq!(dry, m);
        b.vocal_start_ms = 3_100;
        a.vocal_end_ms = 56_100;
        open_verse(&mut dry, &a, &b, a.duration_ms);
        assert_eq!(dry, m);
    }

    #[test]
    fn let_the_first_line_through_at_a_bass_change_after_the_old_singer_stops() {
        use super::super::ear;
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(195..220);
        a.vocal_end_ms = 44_000;
        b.head.as_mut().unwrap().parts = sung_parts(60..118);
        (b.vocal_start_ms, b.vocal_end_ms) = (12_000, 32_000);
        m.in_fade_end_ms = 8_000;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 11_200, at_ms: 12_800, db: -60.0 });
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (m.in_start_ms, m.in_delay_ms, m.bass_swap));
        assert!(q.held_back.is_none() && q.out_eq.is_some());
        a.vocal_end_ms = 52_500;
        a.tail.as_mut().unwrap().parts = sung_parts(200..263);
        assert!(play(&a).is_none(), "keep the second singer back during a held note");
    }

    #[test]
    fn put_a_muted_opening_on_the_last_free_bar_when_it_can_carry_the_bass() {
        use super::super::{ear, warp};
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(196..252);
        a.vocal_end_ms = 50_500;
        b.head.as_mut().unwrap().parts = sung_parts(30..120);
        (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 32_000);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (8_500, 11_500);
        m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_000, db: -12.0, hz: 1_000.0 });
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a, &b).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.bass_swap), (0, 6_000, m.bass_swap));
        assert!(q.vocal_duck.is_none() && q.in_fade_end_ms < 12_000);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        let n = Edge::LEVELS;
        b.head.as_mut().unwrap().parts[n..2 * n].fill(160);
        assert!(play(&a, &b).is_none(), "no pulse under the exposed vocal");
        b.head.as_mut().unwrap().parts[n..2 * n].fill(44);
        a.vocal_end_ms = 56_000;
        assert!(play(&a, &b).is_none(), "the old singer is still leading");

        // With the old voice gone and a riser, the fader alone can
        // open in time. Keep that earlier entry over the closing drums.
        use crate::types::{NoiseSweep, Sweep};
        a.vocal_end_ms = 39_000;
        a.silence_end_ms = 60_000;
        a.tail.as_mut().unwrap().parts = sung_parts(0..0);
        let window = Window { start_ms: 10_500, end_ms: 13_500 };
        m.in_fade_end_ms = 13_000;
        m.bass_swap.as_mut().unwrap().at_ms = 13_500;
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        m.low_pass = Some(Sweep { start_ms: 14_000, end_ms: 18_000, from_hz: 18_000.0, to_hz: 900.0 });
        m.high_pass = Some(Sweep { start_ms: 10_000, end_ms: 14_000, from_hz: 40.0, to_hz: 300.0 });
        assert!(opening_line(&m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT).is_none());
        open_verse(&mut m, &a, &b, a.duration_ms);
        assert_eq!((m.in_delay_ms, m.in_fade_end_ms), (0, 6_000));
    }

    #[test]
    fn let_the_opening_line_answer_the_last_singer_over_the_prepared_band() {
        use super::super::{ear, warp};
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(200..298);
        a.vocal_end_ms = 59_600;
        b.head.as_mut().unwrap().parts = sung_parts(20..120);
        (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 32_000);
        m.in_fade_end_ms = 3_000;
        m.out_unsung_from_ms = Some(51_000);
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&m).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms, q.held_back), (0, 8_000, None));
        assert_eq!(q.out_unsung_from_ms, m.out_unsung_from_ms);
        let line = q.wall_of_in_song(b.vocal_start_ms as f64);
        assert!(line >= q.in_fade_end_ms as f64 && !q.out_sung(line));
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), line));
        m.out_unsung_from_ms = Some(59_000);
        assert!(play(&m).is_none(), "the old singer is still leading");
    }

    #[test]
    fn let_a_drumless_riff_introduce_the_verse_over_the_old_beat() {
        use super::super::{ear, warp};
        use crate::types::Beat;
        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (100.0, 200.0, -14.0, -14.0);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (6_000, 8_000);
        m.fader_ride = Some(FaderRide {
            window: Window { start_ms: 8_000, end_ms: 12_000 }, db: -9.0, outgoing: false, approach: None,
        });
        a.outro_beats = (0..=32).map(|i| Beat { at_ms: 40_000 + 600 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=64).map(|i| Beat { at_ms: 300 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(190..220);
        b.head.as_mut().unwrap().parts = sung_parts(12..110);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (2_400, 40_000, 21_600);
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| opening_line(&m, a, b, &ear::Ear::of(a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a, &b).unwrap();
        assert_eq!(q.in_delay_ms % 2_400, 0);
        assert!(q.in_delay_ms > 0 && q.in_fade_end_ms <= q.in_delay_ms + b.vocal_start_ms);
        assert!(q.fader_ride.is_none() && q.vocal_duck.is_none() && q.out_eq.is_some());
        assert_eq!(q.bass_swap, m.bass_swap);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        let mut singing = a.clone();
        singing.tail.as_mut().unwrap().parts = sung_parts(230..298);
        assert!(play(&singing, &b).is_none(), "two singers competing");
        for x in &mut b.intro_beats { x.at_ms += 110; }
        assert!(play(&a, &b).is_none(), "the strings drift off the old drums");
        a.outro_beats.truncate(6);
        assert!(play(&a, &b).is_none(), "old drums still audible beyond their grid");
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
        assert!(play(&a, &b).is_some(), "a drumless tail under a drumless pickup");
    }

    #[test]
    fn let_the_first_word_replace_a_riser_over_a_drumless_intro() {
        use crate::types::{NoiseSweep, Sweep};
        let (mut m, mut a, mut b) = steady_pair();
        a.vocal_end_ms = 40_000;
        a.tail.as_mut().unwrap().parts = sung_parts(170..200);
        b.head.as_mut().unwrap().parts = sung_parts(30..90);
        b.head.as_mut().unwrap().parts[..30].fill(180);
        (b.vocal_start_ms, b.vocal_end_ms) = (6_000, 30_000);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 10_000, 11_500);
        let window = Window { start_ms: 5_000, end_ms: 9_000 };
        m.high_pass = Some(Sweep { start_ms: 5_000, end_ms: 9_000, from_hz: 40.0, to_hz: 300.0 });
        m.low_pass = Some(Sweep { start_ms: 11_000, end_ms: 20_000, from_hz: 18_000.0, to_hz: 800.0 });
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        let play = |b: &TrackAnalysis| {
            let mut q = m.clone();
            open_verse(&mut q, &a, b, a.duration_ms);
            q
        };
        let q = play(&b);
        assert!(q.in_fade_end_ms < 8_000 && q.noise.is_none());
        assert_eq!(q.in_delay_ms, m.in_delay_ms);
        assert_eq!(q.in_start_ms, m.in_start_ms);
        b.head.as_mut().unwrap().parts[..30].fill(20);
        assert!(play(&b).sounds_same(&m), "the intro has a groove of its own");
    }

    #[test]
    fn a_tempo_change_must_not_run_a_verse_behind_the_closed_fader() {
        use super::super::{ear, warp};
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 10_000, 11_500);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(220..252);
        b.head.as_mut().unwrap().parts = sung_parts(10..100);
        (b.vocal_start_ms, b.vocal_end_ms) = (2_000, 30_000);
        let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        assert_eq!(m.in_song_ms(m.in_heard_ms() as f64), 8_000.0);
        let q = play(&b).unwrap();
        let first = q.wall_of_in_song(b.vocal_start_ms as f64);
        assert!(first >= q.in_fade_end_ms as f64 && first <= 12_000.0);
        assert_eq!(q.in_start_ms, 0);
        assert_eq!(q.bass_swap, m.bass_swap);
        assert_eq!(q.out_glide, m.out_glide);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 20..][..6].fill(180);
        assert!(play(&b).is_none(), "a pause separates two phrases");
        // The words and the drums confirm a breath inside one verse.
        b.vocals.push(crate::types::VocalSpan { start_ms: 2_000, end_ms: 14_000 });
        let verse = play(&b).unwrap();
        assert!(verse.wall_of_in_song(2_000.0) >= verse.in_fade_end_ms as f64);
        assert!(warp::entrance_holds(&verse, &warp::Kept::of(&a, &b), 12_000.0));
        b.head.as_mut().unwrap().parts[10..20].fill(180);
        assert!(play(&b).is_none(), "the pickup has no drums");
        b.head.as_mut().unwrap().parts[10..20].fill(44);
        b.vocals[0].end_ms = 3_800;
        assert!(play(&b).is_none(), "the timed line stops before the gap");
        b.vocals.clear();
        b.head.as_mut().unwrap().parts = sung_parts(10..100);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
        assert!(play(&b).is_none(), "the exposed voice has no beat");
        b.head.as_mut().unwrap().parts = sung_parts(10..100);
        for x in &mut b.intro_beats { x.at_ms += 140; }
        assert!(play(&b).is_none(), "the new entrance drifts off the beat");
    }

    #[test]
    fn use_the_shared_clock_for_a_sparse_intro_even_if_the_bass_filter_ends_between_beats() {
        use super::super::ear;
        use crate::types::{Beat, Rate};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (10_000, 11_500);
        m.bass_swap.as_mut().unwrap().at_ms = 11_700;
        let clock = vec![Rate { at_ms: 0.0, speed: 1.0 }, Rate { at_ms: 20_000.0, speed: 1.0 }];
        m.in_rates = clock.clone();
        m.out_rates = clock;
        let beats = |at| (0..=40_i64).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.outro_beats = beats(40_000);
        b.intro_beats = beats(0);
        a.tail.as_mut().unwrap().parts = sung_parts(220..249);
        b.head.as_mut().unwrap().parts = sung_parts(40..75);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(180);
        (b.vocal_start_ms, b.vocal_end_ms) = (8_000, 30_000);
        let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&b).unwrap();
        assert_eq!(q.in_rates, m.in_rates);
        assert_eq!(q.out_rates, m.out_rates);
        assert_eq!(q.bass_swap, m.bass_swap);
        assert!(q.in_delay_ms >= 2_000);
        let song = &mut b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..];
        song[2..40].fill(36);
        b.vocal_start_ms = 400;
        assert!(play(&b).is_none(), "don't move a short opening chant past the bass change");
    }

    #[test]
    fn a_deep_cut_can_hide_the_first_line_after_an_instrumental_cue() {
        use super::super::ear;
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 120.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 6_000, 10_000);
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 11_000, end_ms: 12_500 }, db: -9.0 });
        m.vocal_duck = Some(VocalDuck { until_ms: 12_500, release_ms: 1_200, db: -7.0, hz: 1_000.0 });
        a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..=40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(220..246);
        b.head.as_mut().unwrap().parts = sung_parts(35..95);
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..][..3].fill(28);
        (b.vocal_start_ms, b.vocal_end_ms) = (7_000, 30_000);
        let play = |m: &TransitionPlan| opening_line(m, &a, &b, &ear::Ear::of(&a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&m).unwrap();
        assert_eq!(q.in_start_ms, m.in_start_ms);
        assert!(q.vocal_duck.is_none() && q.in_delay_ms > m.in_delay_ms);
        assert!(q.wall_of_in_song((b.vocal_start_ms - q.in_start_ms) as f64) >= q.in_fade_end_ms as f64);
        m.fader_ride = None;
        assert!(play(&m).is_none(), "the fader had already opened");
    }

    #[test]
    fn restore_a_missing_bar_when_the_verse_can_land_on_the_bass_swap() {
        use super::super::{ear, warp};
        use crate::types::NoiseSweep;
        let (mut m, mut a, mut b) = steady_pair();
        a.tail.as_mut().unwrap().parts = sung_parts(200..255);
        a.vocal_end_ms = 51_000;
        b.head.as_mut().unwrap().parts = sung_parts(30..120);
        (b.vocal_start_ms, b.vocal_end_ms, b.drop_ms) = (6_000, 32_000, 14_000);
        (m.in_start_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000, 10_000);
        (m.out_fade_start_ms, m.out_fade_end_ms) = (12_000, 16_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        m.noise = Some(NoiseSweep { window, from_hz: 500.0, to_hz: 9_000.0, db: -18.0 });
        let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&b).unwrap();
        assert_eq!(q.in_start_ms, 0);
        assert_eq!(q.wall_of_in_song(6_000.), 12_000.);
        assert!(q.noise.is_none() && q.in_fade_end_ms <= 12_000);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        b.drop_ms = 0;
        assert!(play(&b).is_none(), "keep the riser if there is no later drop");
    }

    #[test]
    fn a_sung_pickup_can_ride_the_last_bar_without_waiting_inside_a_deep_fade() {
        use super::super::{ear, warp};
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 2_000, 8_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..80).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(220..238);
        b.head.as_mut().unwrap().parts = sung_parts(2..100);
        (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 10, 30_000);
        let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&m, &b).unwrap();
        assert_eq!(q.wall_of_in_song((250 - q.in_start_ms) as f64), 10_000.0);
        assert!(q.in_fade_end_ms <= 10_000 && q.out_eq.is_some());
        assert_eq!(q.bass_swap, m.bass_swap);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));
        b.head.as_mut().unwrap().parts = sung_parts(2..4);
        assert!(play(&m, &b).is_none(), "a single exclamation");
        b.head.as_mut().unwrap().parts = sung_parts(2..100);
        m.fader_ride = None;
        assert!(play(&m, &b).is_none(), "keep the open fader");
    }

    #[test]
    fn the_backing_after_a_tempo_change_can_carry_a_full_spoken_pickup() {
        use super::super::{ear, warp};
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (125.0, 90.0, 120.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        m.out_unsung_from_ms = Some(47_000);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 8_000);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        let window = Window { start_ms: 8_500, end_ms: 11_500 };
        m.fader_ride = Some(FaderRide { window, db: -9.0, outgoing: false, approach: None });
        a.outro_beats = (4..=40).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: true }).collect();
        b.intro_beats = (0..40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(210..260);
        b.head.as_mut().unwrap().parts = sung_parts(5..100);
        (b.vocal_start_ms, b.vocal_end_ms) = (1_000, 30_000);
        let play = |b: &TrackAnalysis| opening_line(&m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&b).unwrap();
        assert_eq!(q.out_glide, m.out_glide);
        assert_eq!(q.out_unsung_from_ms, m.out_unsung_from_ms);
        assert_eq!(q.bass_swap, m.bass_swap);
        assert_eq!((q.in_delay_ms - m.in_delay_ms) % 2_000, 0);
        assert!(q.in_fade_end_ms < q.wall_of_in_song(1_000.0) as i64);
        assert!(warp::entrance_holds(&q, &warp::Kept::of(&a, &b), 12_000.0));

        b.head.as_mut().unwrap().parts = sung_parts(5..7);
        assert!(play(&b).is_none(), "a pair of isolated hits");
    }

    #[test]
    fn the_last_pair_can_relax_without_moving_the_earlier_clock() {
        use super::super::ear;
        use crate::types::{Beat, Glide};
        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 3_000, 6_000);
        m.bass_swap.as_mut().unwrap().at_ms = 5_500;
        a.outro_beats = (4..=13).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: i != 12 }).collect();
        a.outro_beats[8].at_ms += 45;
        a.outro_beats[9].at_ms += 110;
        b.intro_beats = (0..80).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(0..0);
        b.head.as_mut().unwrap().parts = sung_parts(2..100);
        (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 10, 30_000);
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).unwrap();
        assert_eq!(q.out_glide, m.out_glide);
        let apart = |i: usize, j: usize| (q.wall_of_in_song((b.intro_beats[j].at_ms - q.in_start_ms) as f64)
            - q.wall_of_out_song((a.outro_beats[i].at_ms - q.out_start_ms) as f64)).abs();
        assert!(apart(8, 0) <= 60.0 && apart(9, 2) <= 20.0);
        a.outro_beats[9].at_ms += 100;
        assert!(play(&a).is_none(), "don't force a double hit");
    }

    #[test]
    fn the_last_downbeat_can_count_in_a_double_time_pickup() {
        use super::super::ear;
        use crate::types::{Beat, Glide};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (125.0, 240.0, -14.0, -14.0);
        m.out_glide = Some(Glide { window: Window { start_ms: 0, end_ms: 2_000 }, to: 0.96 });
        (m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (250, 2_000, 10_000, 11_500);
        (m.out_fade_start_ms, m.out_fade_end_ms) = (12_350, 12_650);
        m.bass_swap.as_mut().unwrap().at_ms = 11_500;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 9_750, at_ms: 12_500, db: -60.0 });
        a.outro_beats = (4..=25).map(|i| Beat { at_ms: 40_040 + 480 * i, downbeat: i % 4 == 0, sure: i < 24 }).collect();
        b.intro_beats = (0..40).map(|i| Beat { at_ms: 250 * (i + 1), downbeat: i % 4 == 0, sure: true }).collect();
        a.tail.as_mut().unwrap().parts = sung_parts(220..259);
        b.head.as_mut().unwrap().parts = sung_parts(0..100);
        (b.silence_start_ms, b.vocal_start_ms, b.vocal_end_ms) = (250, 0, 30_000);
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).unwrap();
        assert_eq!((q.in_start_ms, q.in_delay_ms), (0, 12_000));
        assert!(q.held_back.is_none());
        let swap = q.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, 12_250);
        assert_eq!(q.wall_of_in_song(250.0), 12_250.0);
        a.outro_beats[19].sure = false;
        assert!(play(&a).is_none(), "no closing attack to count from");
    }

    #[test]
    fn let_a_repeated_line_fade_after_the_last_measured_kick() {
        use super::super::ear;
        use crate::types::{BarProfile, Beat, Tail};

        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, a.outro_bpm, b.bpm, b.intro_bpm, a.lufs, b.lufs) = (120., 120., 120., 120., -14., -14.);
        (a.exit_ms, a.vocal_end_ms, a.silence_end_ms) = (44_000, 44_000, 60_000);
        (b.vocal_start_ms, b.vocal_end_ms) = (1_500, 35_000);
        let hit = |t| Beat { at_ms: t, downbeat: t % 2_000 == 0, sure: true };
        a.outro_beats = (0..=8).map(|i| hit(40_000 + 500 * i)).collect();
        b.intro_beats = (0..40).map(|i| hit(500 * i)).collect();
        a.outro_bars = (0..8).map(|i| BarProfile {
            start_ms: 44_000 + i * 2_000, level_db: -3.0 * i as f32, pulse: 0.9, voice: 0.8, repeat4: Some(0.75), ..BarProfile::default()
        }).collect();
        let tail = a.tail.as_mut().unwrap();
        tail.parts = sung_parts(200..222);
        tail.parts[222..Edge::LEVELS].fill(180);
        b.head.as_mut().unwrap().parts = sung_parts(7..120);
        (m.in_start_ms, m.in_fade_end_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (1_000, 2_000, 4_500, 8_000);
        m.out_tail = Some(Tail { db: -12., end_ms: 13_000 });
        m.bass_swap = Some(BassSwap { at_ms: 2_000, len_ms: 2_000, cut_hz: 180. });
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 6_400, db: -60. });
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&a).expect("the last kick anchors a two-bar count");
        assert_eq!(q.in_start_ms, 0);
        assert!(q.in_delay_ms.abs_diff(7_000) <= 20);
        assert_eq!(q.wall_of_in_song(1_500.), q.in_delay_ms as f64 + 1_500.);
        assert!(q.reverb.unwrap().send.end_ms < q.out_fade_end_ms);
        assert!(q.out_fade_end_ms <= m.out_tail.unwrap().end_ms);
        assert!(q.in_eq.is_some() && q.fader_ride.unwrap().db < 0.0);
        let mut soft = b.clone();
        soft.head.as_mut().unwrap().levels[..7].fill(64);
        let soft = opening_line(&m, &a, &soft, &ear::Ear::of(&a, &soft).unwrap(), DJ_DRIFT_LIMIT).unwrap();
        assert!(soft.in_eq.is_none() && soft.fader_ride.is_none());

        let mut once = a.clone();
        once.outro_bars[1].repeat4 = None;
        assert!(play(&once).unwrap().reverb.is_none(), "the closing line is not a repeat");
        a.outro_beats.push(hit(48_000));
        assert!(play(&a).is_none_or(|p| p.reverb.is_none()), "a real drum attack still follows");
    }

    #[test]
    fn let_a_loud_riff_ring_under_the_pickup_instead_of_covering_the_singer() {
        use super::super::ear;
        let (mut m, mut a, mut b) = steady_pair();
        (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 30_000);
        a.silence_end_ms = 60_000;
        a.tail.as_mut().unwrap().parts = sung_parts(200..231);
        b.head.as_mut().unwrap().parts = sung_parts(20..120);
        (m.in_fade_end_ms, m.out_fade_start_ms) = (5_000, 12_000);
        m.bass_swap.as_mut().unwrap().at_ms = 7_500;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
        let play = |a: &TrackAnalysis| opening_line(&m, a, &b, &ear::Ear::of(a, &b).unwrap(), DJ_DRIFT_LIMIT).unwrap();
        let band = 2 * Edge::LEVELS..3 * Edge::LEVELS;
        a.tail.as_mut().unwrap().parts[band.clone()].fill(24);
        let q = play(&a);
        assert_eq!(q.wall_of_in_song(4_000.), 12_000.);
        assert_eq!(q.reverb.unwrap().send.end_ms, 11_500);
        assert_eq!(q.bass_swap.unwrap().at_ms, 11_500);
        assert_eq!(q.out_fade_end_ms, 13_000);
        assert!(q.in_fade_end_ms <= 11_000 && q.held_back.is_none());

        a.tail.as_mut().unwrap().parts[band].fill(110);
        assert!(play(&a).reverb.is_none(), "a clear pickup needs no effect");
    }

    #[test]
    fn let_the_old_singer_finish_instead_of_muting_the_opening_line() {
        use super::super::ear;
        let (mut m, mut a, mut b) = steady_pair();
        (b.vocal_start_ms, b.vocal_end_ms) = (4_000, 30_000);
        a.vocal_end_ms = 52_000;
        a.tail.as_mut().unwrap().parts = sung_parts(200..260);
        b.head.as_mut().unwrap().parts = sung_parts(20..120);
        (m.in_fade_end_ms, m.out_fade_start_ms) = (5_000, 12_000);
        m.bass_swap.as_mut().unwrap().at_ms = 7_500;
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 3_800, at_ms: 12_000, db: -60.0 });
        let play = |m: &TransitionPlan, b: &TrackAnalysis| opening_line(m, &a, b, &ear::Ear::of(&a, b).unwrap(), DJ_DRIFT_LIMIT);
        let q = play(&m, &b).unwrap();
        assert_eq!(q.in_start_ms, m.in_start_ms);
        assert_eq!(q.in_delay_ms, 8_000);
        assert!(q.in_fade_end_ms < 12_000 && q.bass_swap.unwrap().at_ms >= q.in_delay_ms);
        assert_eq!(q.wall_of_in_song(4_000.0), 12_000.0);
        assert!(q.held_back.is_none());
        assert_eq!(q.wall_of_in_song(4_000.0), q.wall_of_out_song((a.vocal_end_ms - q.out_start_ms) as f64));

        let mut long = a.clone();
        long.tail.as_mut().unwrap().parts = sung_parts(200..267);
        let ear = ear::Ear::of(&long, &b).unwrap();
        let reply = opening_line(&m, &long, &b, &ear, DJ_DRIFT_LIMIT).unwrap();
        assert_eq!(reply.in_delay_ms, 10_000, "one more bar for the held note");
        assert_eq!(ear.hear(&reply).voices_s, 0.0);

        let mut drop = m.clone();
        let mut intro = b.clone();
        intro.vocal_start_ms = 16_000;
        intro.drop_ms = 16_000;
        intro.head.as_mut().unwrap().parts = sung_parts(80..150);
        drop.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 18_000, db: -60.0 });
        drop.bass_swap.as_mut().unwrap().at_ms = 15_500;
        assert!(play(&drop, &intro).is_none(), "keep the instrumental run-up into the drop");

        let mut later = m.clone();
        later.held_back.as_mut().unwrap().from_ms = 8_000;
        assert!(play(&later, &b).is_none(), "the opening was already playing");
        b.intro_beats.clear();
        assert!(play(&m, &b).is_none(), "no measured clock for a later entrance");
    }

    #[test]
    fn let_a_long_intro_play_later_instead_of_muting_the_start_of_a_verse() {
        use super::super::{ear, warp};
        use crate::types::{Beat, Bend};

        let (mut m, mut a, mut b) = under(28, 28);
        (m.in_delay_ms, m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 2_000, 6_000);
        (m.out_fade_start_ms, m.out_fade_end_ms) = (18_000, 20_000);
        m.bass_swap.as_mut().unwrap().at_ms = 8_000;
        let beats = |at: i64| (0..=40_i64).map(|i| Beat { at_ms: at + 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        a.outro_beats = beats(40_000);
        b.intro_beats = beats(0);
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
        a.tail.as_mut().unwrap().parts = sung_parts(260..294);
        b.head.as_mut().unwrap().parts = sung_parts(70..150);
        a.vocal_end_ms = 58_800;
        (b.vocal_start_ms, b.vocal_end_ms) = (14_000, 30_000);
        let grid = warp::Kept::of(&a, &b);
        let ear = ear::Ear::of(&a, &b).unwrap();
        assert!(ear.hear(&m).voices_s > 1.0);
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 15_500, at_ms: 19_000, db: -60.0 });
        let mixed = after_fade(&m, &a, &b, &grid).unwrap();
        assert_eq!(mixed.in_delay_ms, 6_000);
        assert!(mixed.held_back.is_none());
        assert_eq!(mixed.bass_swap, m.bass_swap);
        assert_eq!(mixed.wall_of_in_song(14_000.0), 20_000.0);
        assert_eq!(ear.hear(&mixed).voices_s, 0.0);
        assert!(mixed.in_fade_start_ms >= mixed.in_delay_ms && mixed.in_fade_end_ms <= mixed.bass_swap.unwrap().at_ms);

        m.out_start_ms -= 2_000;
        assert!(after_fade(&m, &a, &b, &grid).is_none(), "would cut the old line");
        m.out_start_ms += 2_000;
        m.bend = Some(Bend { start_ms: 4_000, end_ms: 20_000 });
        assert!(after_fade(&m, &a, &b, &grid).is_none(), "late for the bend");
        m.bend = None;
        b.drop_ms = 15_000;
        assert!(after_fade(&m, &a, &b, &grid).is_none());
        b.drop_ms = 0;
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 30..][..3].fill(32);
        assert!(after_fade(&m, &a, &b, &grid).is_none(), "an earlier recorded pickup");
        b.head.as_mut().unwrap().parts = sung_parts(70..150);
        let few = warp::Kept { out: grid.out, inc: grid.inc[..3].to_vec(), moves: Default::default() };
        assert!(after_fade(&m, &a, &b, &few).is_none(), "only two beats after the cue");
        for beat in &mut b.intro_beats { beat.at_ms += 180; }
        assert!(after_fade(&m, &a, &b, &warp::Kept::of(&a, &b)).is_none(), "the two grids disagree");
    }

    fn sung_parts(sung: std::ops::Range<usize>) -> Vec<u8> {
        let mut parts = vec![44; 4 * Edge::LEVELS];
        let voice = &mut parts[3 * Edge::LEVELS..];
        voice.fill(160);
        voice[sung].fill(40);
        parts
    }

    #[test]
    fn a_quiet_instrumental_rises_under_the_last_shout() {
        use crate::types::{Beat, Tail};
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let (mut m, mut a, mut b) = under(28, 68);
        a.lufs = -14.0;
        a.vocal_end_ms = 56_000;
        a.tail.as_mut().unwrap().parts = sung_parts(238..280);
        b.lufs = -14.0;
        b.intro_bpm = 120.0;
        b.intro_beats_per_bar = 4;
        b.intro_bars = (0..5).map(|i| BarProfile { start_ms: 2_000 * i, level_db: -18.0, ..Default::default() }).collect();
        b.intro_beats = (0..40).map(|i| Beat { at_ms: 500 * i, downbeat: i % 4 == 0, sure: true }).collect();
        let head = b.head.as_mut().unwrap();
        head.levels[80..].fill(40);
        head.parts = vec![160; 4 * Edge::LEVELS];
        (m.out_fade_start_ms, m.out_fade_end_ms) = (7_700, 8_000);
        m.out_tail = Some(Tail { db: -12.0, end_ms: 16_000 });
        m.bass_swap.as_mut().unwrap().at_ms = 8_000;
        m.fader_ride = Some(FaderRide { window: Window { start_ms: 8_500, end_ms: 22_000 }, db: 4.0, outgoing: false, approach: None });
        let play = |b: &TrackAnalysis| over_quiet_intro(&m, &a, b, room);
        let q = play(&b).unwrap();
        assert_eq!((q.in_start_ms, q.out_tail, q.out_fade_end_ms), (8_000, None, 16_000));
        assert!(q.out_fade_start_ms >= 8_000 && q.out_fade_end_ms <= q.duration_ms);
        assert_eq!(q.bass_swap, m.bass_swap);
        b.vocal_start_ms = 18_000;
        b.vocal_end_ms = 46_000;
        assert!(play(&b).is_none());
        b.vocal_end_ms = 0;
        b.intro_beats.iter_mut().for_each(|beat| beat.at_ms += 150);
        assert!(play(&b).is_none());
    }

    #[test]
    fn a_fading_line_can_finish_under_the_quiet_pickup() {
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 14_000, slows: None, loose: false, line: None, over: None };
        let mut tail = Edge { levels: vec![24; Edge::LEVELS], parts: sung_parts(0..Edge::LEVELS), ..Edge::default() };
        for (i, level) in tail.levels[Edge::LEVELS - 80..].iter_mut().enumerate() {
            *level += i as u8;
        }
        let a = TrackAnalysis {
            duration_ms: room.out_dur, silence_end_ms: room.out_dur, vocal_end_ms: 58_000, tail: Some(tail),
            lufs: -12.0, outro_beats_per_bar: 4, ..TrackAnalysis::default()
        };
        let mut b = TrackAnalysis {
            duration_ms: room.in_dur, lufs: -12.0, intro_beats_per_bar: 4,
            head: Some(Edge { levels: vec![58; Edge::LEVELS], parts: vec![140; 4 * Edge::LEVELS], ..Edge::default() }), ..TrackAnalysis::default()
        };
        let mut m = super::super::blank(TransitionKind::FilterRide, 42_000, 0, 4_000, String::new());
        m.out_fade_start_ms = 3_000;
        m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 4_000, end_ms: 14_000 }, db: 4.0 });
        let release = |b: &TrackAnalysis, room| recorded_release(&m, &a, b, room);
        assert!(release(&b, room).is_some_and(|end| (11_000..=13_000).contains(&end)));
        assert_eq!(release(&b, Room { max_len: 9_000, ..room }), Some(9_000));
        b.intro_beats_per_bar = 3;
        assert_eq!(release(&b, room), None);
        b.intro_beats_per_bar = 4;
        b.vocal_start_ms = 7_000;
        b.vocal_end_ms = 50_000;
        assert_eq!(release(&b, room), None);
    }

    #[test]
    fn an_early_exit_checks_the_untrimmed_line_across_the_actual_fade() {
        use crate::types::VocalSpan;
        let (mut m, mut a, b) = under(28, 28);
        (a.bpm, a.lufs, a.silence_end_ms) = (120.0, -14.0, 60_000);
        (m.out_start_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (30_000, 12_000, 15_000);
        a.tail.as_mut().unwrap().parts = sung_parts(200..250);
        assert!(cuts_refrain(&m, &a, &b));
        a.vocals = vec![VocalSpan { start_ms: 41_000, end_ms: 44_800 }, VocalSpan { start_ms: 46_000, end_ms: 52_000 }];
        assert!(!cuts_refrain(&m, &a, &b), "a gap in the timed words");
        a.vocals[0].end_ms = 45_300;
        assert!(cuts_refrain(&m, &a, &b));
        a.tail.as_mut().unwrap().parts = sung_parts(200..214);
        assert!(!cuts_refrain(&m, &a, &b), "a measured rest even inside a long span");
        a.tail.as_mut().unwrap().parts = sung_parts(200..250);
        a.silence_end_ms = 46_000;
        assert!(!cuts_refrain(&m, &a, &b), "the song ends here anyway");
    }

    #[test]
    fn a_long_stretch_of_bare_backing_must_earn_the_early_exit() {
        let (mut m, mut a, mut b) = under(28, 28);
        (a.bpm, a.lufs, a.silence_end_ms, a.vocal_end_ms) = (120.0, -14.0, 60_000, 59_000);
        a.tail.as_mut().unwrap().parts = sung_parts(150..290);
        (m.out_start_ms, m.out_fade_start_ms, m.out_fade_end_ms) = (30_000, 12_000, 18_000);
        m.out_unsung_from_ms = Some(38_000);
        assert!(cuts_refrain(&m, &a, &b), "the kit plays for two bars with the singer removed");
        m.bass_swap.as_mut().unwrap().at_ms = 8_000;
        assert!(!cuts_refrain(&m, &a, &b), "the beat hands over to an instrumental");
        (b.vocal_start_ms, b.vocal_end_ms) = (9_000, 40_000);
        assert!(cuts_refrain(&m, &a, &b), "the erased chorus would sit under the new voice");
        m.out_unsung_from_ms = Some(45_000);
        assert!(!cuts_refrain(&m, &a, &b), "a short vocal trade");
        m.out_unsung_from_ms = Some(42_000);
        m.held_back = Some(HeldBack { part: Part::Voice, from_ms: 9_000, at_ms: 14_500, db: -60.0 });
        assert!(cuts_refrain(&m, &a, &b), "both singers would be muted after the bass changes hands");
    }

    #[test]
    fn release_the_first_word_when_the_old_singer_has_already_left() {
        let (mut m, _, mut b) = under(28, 28);
        m.in_start_ms = 1_000;
        m.in_delay_ms = 2_000;
        (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 6_000);
        m.tempo_ratio = 1.1;
        b.vocal_start_ms = 12_000;
        b.vocal_end_ms = 52_000;
        let hold = HeldBack { part: Part::Voice, from_ms: 9_000, at_ms: 15_000, db: -60.0 };
        m.held_back = Some(hold);
        m.out_unsung_from_ms = Some(51_900);
        answer_rest(&mut m, &b);
        assert_eq!(m.held_back, Some(hold), "still fading the old singer");
        m.out_unsung_from_ms = Some(51_000);
        b.drop_ms = 14_000;
        answer_rest(&mut m, &b);
        assert_eq!(m.held_back, Some(hold), "keep a tag held until the drop");
        b.drop_ms = 10_000;
        answer_rest(&mut m, &b);
        assert_eq!(m.held_back, Some(HeldBack { at_ms: 12_000, ..hold }));
    }

    #[test]
    fn holding_both_singers_can_erase_a_verse() {
        let (mut p, _, mut b) = under(28, 28);
        (b.bpm, b.beats_per_bar, b.lufs, b.vocal_end_ms) = (120.0, 4, -14.0, 51_000);
        let voice = |b: &mut TrackAnalysis, count| b.head.as_mut().unwrap().parts = sung_parts(0..count);
        voice(&mut b, 40);
        p.held_back = Some(HeldBack { part: Part::Voice, from_ms: 0, at_ms: 8_000, db: -60.0 });
        assert!(!loses_both_leads(&p, &b));
        p.out_unsung_from_ms = Some(42_000);
        assert!(loses_both_leads(&p, &b));
        b.drop_ms = 8_000;
        assert!(!loses_both_leads(&p, &b), "a tag held until the drop");
        b.drop_ms = 0;
        p.held_back.as_mut().unwrap().at_ms = 3_900;
        assert!(!loses_both_leads(&p, &b), "less than two bars");
        p.held_back.as_mut().unwrap().at_ms = 16_000;
        voice(&mut b, 24);
        assert!(!loses_both_leads(&p, &b), "mostly instrumental");
    }

    #[test]
    fn a_sung_pickup_can_wait_for_the_last_line_without_losing_its_first_word() {
        use super::super::{ear, polish, warp, Known};
        use crate::types::{MixStyle, VocalSpan};

        let (mut m, mut a, mut b) = under(28, 36);
        m.fade_curve = FadeCurve::SineSquared;
        (m.in_start_ms, m.in_delay_ms, m.tempo_ratio) = (400, 2_000, 1.08);
        (m.in_fade_start_ms, m.in_fade_end_ms) = (2_000, 4_000);
        (a.bpm, b.bpm) = (120.0, 120.0 / m.tempo_ratio);
        (a.lufs, b.lufs) = (-14.0, -18.0);
        a.tail.as_mut().unwrap().parts = sung_parts(195..235);
        b.head.as_mut().unwrap().parts = sung_parts(13..80);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        a.vocal_end_ms = 47_000;
        a.vocals.push(VocalSpan { start_ms: 39_000, end_ms: 47_000 });
        (b.vocal_start_ms, b.vocal_end_ms) = (2_560, 16_000);
        b.vocals.push(VocalSpan { start_ms: 2_560, end_ms: 16_000 });
        let beats = warp::Kept::of(&a, &b);
        let ear = ear::Ear::of(&a, &b).unwrap();
        let room = Room { out_dur: 60_000, in_dur: 60_000, max_len: 20_000, slows: None, loose: false, line: None, over: None };
        let s = AutoMixSettings { style: MixStyle::Dj, ..AutoMixSettings::default() };
        assert!(ear.hear(&m).voices_s > 1.0);
        assert!(answer(&m, &a, &b, &beats).is_some());
        m.bend = Some(crate::types::Bend { start_ms: 2_000, end_ms: 20_000 });
        assert!(answer(&m, &a, &b, &beats).is_none());
        m.bend = None;
        let mut mixed = m.clone();
        polish(&mut mixed, &a, &b, room, &s, Some(Known { beats: &beats, ear: Some(&ear) }));
        let first = mixed.wall_of_in_song((b.vocal_start_ms - mixed.in_start_ms) as f64);
        assert!(mixed.held_back.is_none() && deck_gains(&mixed)(first).1 > 0.6, "{mixed:?}");
        assert!((first - mixed.bass_swap.unwrap().at_ms as f64).abs() <= 1.0, "{mixed:?}");
        assert_eq!(ear.hear(&mixed).voices_s, 0.0);

        // A drop, even a single bar of drums, or an intentional cue past the singer stays where it was.
        b.drop_ms = 12_000;
        assert!(answer(&m, &a, &b, &beats).is_none());
        b.drop_ms = 0;
        b.head.as_mut().unwrap().parts[80..90].fill(36);
        assert!(answer(&m, &a, &b, &beats).is_none());
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        m.in_start_ms = 6_000;
        assert!(answer(&m, &a, &b, &beats).is_none());
        m.in_start_ms = 400;
        b.head.as_mut().unwrap().parts[3 * Edge::LEVELS + 14..].fill(160);
        assert!(answer(&m, &a, &b, &beats).is_none(), "one isolated syllable");
    }

    #[test]
    fn a_next_song_well_under_the_old_one_keeps_its_level() {
        let (mut m, a, b) = under(28, 44);
        come_under(&mut m, &a, &b);
        assert!(m.fader_ride.is_none() && m.highs_in.is_none());
        assert_eq!(rises_db(&m, &a, &b), 0.0);
        // Songs nobody measured in bands are left alone.
        let (mut m, a, mut b) = under(48, 28);
        b.head.as_mut().unwrap().mids.clear();
        come_under(&mut m, &a, &b);
        assert!(m.fader_ride.is_none() && m.highs_in.is_none());
    }

    #[test]
    fn a_rise_the_old_song_makes_by_itself_is_not_the_next_ones_and_nothing_measured_says_nothing() {
        let (m, mut a, b) = under(48, 70);
        let tail = a.tail.as_mut().unwrap();
        for l in [&mut tail.mids, &mut tail.highs] { l[202..].fill(40); }
        assert_eq!(rises_db(&m, &a, &b), 0.0);
        // The next song comes in before the old one's last minute.
        a.duration_ms = 120_000;
        assert!(RunUp::of(&m, &a, &b, false).is_none());
        assert_eq!(rises_db(&m, &a, &b), 0.0);
    }

    #[test]
    fn the_next_singer_is_held_from_just_before_the_first_word_to_the_bar_after_the_old_ones_last() {
        let (mut m, mut a, mut b) = under(28, 28);
        let bars = |from: i64, sung: std::ops::Range<i64>| (0..30).map(|i| from + 2000 * i).map(|start_ms| BarProfile { start_ms, voice: if sung.contains(&start_ms) { 1.0 } else { 0.0 }, pulse: 1.0, ..BarProfile::default() }).collect::<Vec<_>>();
        (a.outro_bars, a.vocal_end_ms) = (bars(0, 0..50_000), 50_000);
        (b.intro_bars, b.vocal_start_ms, b.vocal_end_ms) = (bars(0, 6_000..60_000), 6_000, 60_000);
        for x in [&mut a, &mut b] { (x.bpm, x.beats_per_bar) = (120.0, 4); }
        let unheard = hold_singer(&mut m, &a, &b, None);
        let h = m.held_back.expect("both sing for four seconds");
        assert_eq!(h.part, Part::Voice);
        assert!((5_000..=6_000).contains(&h.from_ms), "what plays until then has no voice in it: {h:?}");
        assert!((10_000..=12_000).contains(&h.at_ms), "{h:?}");
        assert!((3.5..=6.5).contains(&unheard), "{unheard}");
        // They hear a word in a bar that is mostly rest: from before it, too.
        let mut p = under(28, 28).0;
        let sung = |from: usize| Some(Edge { parts: (0..4).flat_map(|k| (0..Edge::LEVELS).map(move |i| if k == 3 && i >= from { 28 } else { 200 })).collect(), ..Edge::default() });
        let (mut a, mut b) = (a, b);
        (a.tail, a.lufs, b.head, b.lufs) = (sung(0), -14.0, sung(25), -14.0);
        let mut parted = p.clone();
        parted.out_unsung_from_ms = Some(48_000);
        keep_voices_apart(&mut parted, &a, &b);
        assert_eq!(parted.vocal_duck.unwrap().until_ms, 8_000, "the middle comes back as the old singer goes");
        let residual = Some((7_600, 10_400));
        assert_eq!(hold_singer(&mut parted, &a, &b, residual), 0.0);
        assert!(parted.held_back.is_none(), "a trace of the old singer can't take the new one out too");
        assert!(hold_singer(&mut p, &a, &b, None) > 3.0);
        assert!((4_000..=4_700).contains(&p.held_back.unwrap().from_ms), "{:?}", p.held_back);
        // Nobody to wait for.
        let (mut m, a, _) = under(28, 28);
        assert_eq!(hold_singer(&mut m, &a, &b, None), 0.0);
        assert!(m.held_back.is_none());
    }

    #[test]
    fn a_pickup_after_the_clash_returns_before_the_next_bar() {
        let (mut m, a, mut b) = under(28, 28);
        (b.bpm, b.beats_per_bar, b.lufs) = (120.0, 4, -14.0);
        b.intro_bars = vec![BarProfile { start_ms: 12_000, ..BarProfile::default() }];
        b.head.as_mut().unwrap().parts = vec![28; 4 * Edge::LEVELS];
        let clash = Some((7_600, 10_400));
        let mut continuous = m.clone();
        let long = hold_singer(&mut continuous, &a, &b, clash);
        assert_eq!(continuous.held_back.unwrap().at_ms, 12_000, "no rest to release into");

        // The next syllable is a pickup at 11.4 s, well before the downbeat.
        let voice = &mut b.head.as_mut().unwrap().parts[3 * Edge::LEVELS..];
        voice[53..57].fill(180);
        let missed = hold_singer(&mut m, &a, &b, clash);
        let h = m.held_back.unwrap();
        assert!((10_800..=11_200).contains(&h.at_ms), "{h:?}");
        assert!(missed < long - 0.4, "the pickup is heard");
    }

    #[test]
    fn leaving_the_singer_out_for_bars_is_heard_even_after_the_bass_changes() {
        let (mut m, a, mut b) = under(28, 28);
        m.out_unsung_from_ms = Some(52_000);
        b.vocal_start_ms = 12_000;
        let answered = separation_cost(&m, &a, &b);
        b.vocal_start_ms = 18_000;
        let waiting = separation_cost(&m, &a, &b);
        assert!(waiting > answered);
        m.out_fade_end_ms = 12_000;
        let gone = separation_cost(&m, &a, &b);
        assert!(gone < answered);
        b.vocal_start_ms = 12_000;
        assert_eq!(separation_cost(&m, &a, &b), gone, "no cost for waiting past the old fade");
        m.out_unsung_from_ms = None;
        assert_eq!(separation_cost(&m, &a, &b), 0.0);
    }

    #[test]
    fn a_long_tail_does_not_force_the_next_singer_to_wait() {
        let (mut m, a, b) = under(28, 28);
        m.out_unsung_from_ms = Some(50_000);
        let solo = separation_cost(&m, &a, &b);
        m.out_fade_end_ms = 18_000;
        assert_eq!(separation_cost(&m, &a, &b), solo, "already four bars under the new song");
        m.held_back = Some(crate::types::HeldBack { part: Part::Voice, from_ms: 0, at_ms: 3_000, db: -60.0 });
        let both = separation_cost(&m, &a, &b);
        m.out_unsung_from_ms = None;
        let wait = separation_cost(&m, &a, &b);
        assert!(wait > 0.0 && both > solo + wait);
        m.held_back.as_mut().unwrap().at_ms = 6_000;
        assert!(separation_cost(&m, &a, &b) > wait);
    }

    #[test]
    fn keep_the_refrain_over_a_drum_and_horn_intro() {
        let (mut m, mut a, mut b) = under(28, 28);
        m.in_fade_end_ms = 8_000;
        (a.bpm, b.bpm, a.lufs, b.lufs) = (120.0, 120.0, -14.0, -14.0);
        let n = Edge::LEVELS;
        let old = &mut a.tail.as_mut().unwrap().parts;
        *old = vec![28; 4 * n];
        old[3 * n + 220..3 * n + 230].fill(200);
        (b.vocal_start_ms, b.vocal_end_ms) = (23_000, 55_000);
        let head = &mut b.head.as_mut().unwrap().parts;
        *head = vec![28; 4 * n];
        head[3 * n..3 * n + 115].fill(72);
        a.vocal_end_ms = a.duration_ms;
        assert!(!part_singers(&mut m, &a, &b, 7_000), "a faint trace in the voice part is not a singer");

        let mut tag = a.clone();
        tag.tail.as_mut().unwrap().parts[3 * n + 238..].fill(200);
        tag.vocal_end_ms = 47_600;
        assert!(part_singers(&mut m.clone(), &tag, &b, 7_000), "a short tag can give way to the riff");
        // A word before the timed lyrics can arrive during either fade.
        for first in [35, 80] {
            let mut pickup = b.clone();
            pickup.head.as_mut().unwrap().parts[3 * n + first..3 * n + first + 6].fill(28);
            assert!(part_singers(&mut m.clone(), &a, &pickup, 7_000), "keep the lead at block {first}");
        }
        a.vocal_end_ms = m.out_start_ms + 15_000;
        b.head.as_mut().unwrap().parts[3 * n + 80..3 * n + 86].fill(28);
        assert!(!part_singers(&mut m, &a, &b, 7_000), "the opening follows the last word");
    }

    /// The old song plays on without its singer from the first rest around the change on, if they would sing again.
    #[test]
    fn the_singers_change_places_in_a_rest() {
        let (m, mut a, b) = under(28, 28);
        let swap = m.bass_swap.expect("the bass changes hands").at_ms;
        a.lufs = -14.0;
        let first = a.duration_ms - Edge::LEVELS as i64 * Edge::LEVEL_MS;
        let step = |wall: i64| ((m.out_start_ms as f64 + m.out_heard_ms(wall as f64)) as i64 - first) / Edge::LEVEL_MS;
        let at = |rest: std::ops::Range<i64>, level: u8, together: i64| {
            let (mut m, mut a) = (m.clone(), a.clone());
            a.tail = Some(Edge { parts: (0..4 * Edge::LEVELS).map(|i| if rest.contains(&(i as i64 - 3 * Edge::LEVELS as i64)) { level } else { 28 }).collect(), ..Edge::default() });
            part_singers(&mut m, &a, &b, together).then(|| m.out_unsung_from_ms.expect("where from"))
        };
        let parted = |rest, level| at(rest, level, swap);
        let rest = step(swap)..step(swap) + 10;
        let from = parted(rest.clone(), 200).expect("they rest for two seconds");
        let begins = first + rest.start * Edge::LEVEL_MS;
        assert!((begins..=begins + 3 * Edge::LEVEL_MS).contains(&from), "{from} in a rest from {begins}");
        assert_eq!(parted(rest.start..rest.start + 1, 200), None, "a breath");
        assert_eq!(parted(rest.clone(), 56), None, "as good as sung through");
        assert_eq!(parted(rest.start..Edge::LEVELS as i64, 200), None, "nothing more is sung");
        assert_eq!(parted(rest.start - 40..rest.start - 20, 200), None, "long before the change");
        let early = step(4_000)..step(6_000);
        let from = at(early.clone(), 200, 7_000).expect("the next verse begins well before the bass changes");
        assert!((45_400..46_000).contains(&from), "the last pause before the verse, got {from}");
        assert_eq!(at(early, 200, 11_000), None, "keep singing if the new voice waits for the bass");
        let mut fade = m.clone();
        fade.bass_swap = None;
        assert!(!part_singers(&mut fade, &a, &b, swap), "not matched on the beat");
    }
}
