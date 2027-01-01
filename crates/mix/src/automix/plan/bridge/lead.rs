//! A quiet count-in or unaccompanied line before a much louder entrance.
//! Return to the ordinary fader before the block containing the first attack.

use super::{
    preroll, sings_before, FaderRide, Levels, Opening, Room, TrackAnalysis, TransitionKind, TransitionPlan, Window, STEP,
};
use super::super as plan;
use crate::types::{AutoMixSettings, VocalDuck};

struct Pickup {
    length: i64,
    first: f32,
    peak: f32,
    low: f32,
    band: f32,
    sustained: bool,
}

impl Pickup {
    fn measure(head: &Levels, start: i64) -> Option<Self> {
        let block = start.div_euclid(STEP) * STEP;
        let first = head.db(block, 5)?;
        if !(-48.0..=-22.0).contains(&first) {
            return None;
        }
        let mut peak = -100.0f32;
        let mut low = 0.0f32;
        let mut heard = 0;
        for i in 0..=9000 / STEP {
            let t = block + i * STEP;
            let db = head.db(t, 1)?;
            if db > first + 11.0 {
                let length = t - start;
                let band = head.db(t, 5)?;
                let sustained = 3 * heard >= 2 * i;
                return (length >= 1100).then_some(Self {
                    length,
                    first,
                    peak,
                    low,
                    band,
                    sustained,
                });
            }
            peak = peak.max(db);
            low = low.min(db);
            heard += i64::from(db >= -44.0);
        }
        None
    }

    fn phrase(head: &Levels, start: i64) -> Option<Self> {
        Self::measure(head, start).filter(|p| {
            !p.is_count_in() && p.sustained && p.band >= -24.0 && p.band >= p.first + 12.0 && p.band >= p.peak + 6.0
        })
    }

    fn under_fade(&self, tail: &Levels, from: i64, last: i64) -> Option<i64> {
        let quiet = (tail.db(from - 2000, 10)? - 12.0).min(-22.0);
        let limit = last.min(4000).min(self.length - 500);
        let mut start = last;
        for back in (600..=limit).step_by(STEP as usize) {
            if tail.db(from + last - back, 3)? > quiet {
                break;
            }
            start = last - back;
        }
        // A short breath may be part of the phrase.
        (last - start >= 1000).then_some(start)
    }

    fn is_count_in(&self) -> bool {
        self.first <= -30.0 && self.length <= 3200 && self.peak - self.low >= 5.0 && self.band >= self.first + 18.0
    }

    // A soft syllable alone cannot carry the level between two loud
    // bands. Let the first downbeat answer a real strike near the stop.
    fn landing(&self, a: &TrackAnalysis, b: &TrackAnalysis, last: f32) -> Option<i64> {
        if self.length > 4500 || last - self.peak < 12.0 || (last - self.band).abs() > 6.0 {
            return None;
        }
        let cue = b.silence_start_ms;
        let hit = b.intro_beats.iter().find(|beat| {
            beat.sure && beat.downbeat && (beat.at_ms - cue - self.length).abs() <= STEP
        })?;
        let strike = a.outro_beats.iter().rev().find(|beat| {
            beat.sure && (350..=1200).contains(&(a.stop_ms - beat.at_ms))
        })?;
        Some(a.stop_ms - strike.at_ms + hit.at_ms - cue)
    }
}

/// A short count-in can be 30 dB below the first chord. Look for
/// distinct syllables followed by a sustained entrance.
pub(super) fn count_in(head: &Levels, start: i64, last: f32, sung: bool) -> Option<(f32, i64)> {
    let p = Pickup::measure(head, start)?;
    if !p.is_count_in() {
        return None;
    }
    // Even when pitch tracking misses a spoken pickup, a distinct
    // call followed by a pause is worth keeping.
    if !sung && (p.low > p.peak - 14.0 || p.peak < -38.0) {
        return None;
    }
    let lift = ((last + 6.0).min(-17.0) - p.peak).min(20.0);
    (lift >= 3.0).then_some((lift, p.length))
}

/// An exposed first line in a DJ transition is already the new lead.
/// Ease from its opening level to its peak and drop the lift before the band.
pub(in super::super) fn lift_first_line(m: &mut TransitionPlan, b: &TrackAnalysis) -> bool {
    if m.opening.is_some() || m.in_start_ms > b.vocal_start_ms + plan::MIN_FADE_MS
        || m.in_fade_start_ms != m.in_delay_ms || m.in_fade_end_ms <= m.in_fade_start_ms {
        return false;
    }
    let Some(head) = &b.head else { return false };
    let levels = Levels { start: 0, data: &head.levels };
    let Some(p) = Pickup::measure(&levels, m.in_start_ms) else { return false };
    let start_ms = m.in_fade_start_ms;
    // A word followed by a breath can be much louder than its first
    // second. Set the gain from the word and let its attack through.
    let word = levels.db(m.in_start_ms, 1).filter(|&db| db >= p.first + 3.0 && p.low <= p.first - 20.0 && p.length >= 2_000);
    let (length, target, from_db, fade) = if let Some(db) = word {
        let length = (p.length - 2 * STEP).min(m.duration_ms - start_ms);
        if length < 1_500 { return false; }
        (length, b.lufs, (b.lufs - db).clamp(0.0, 6.0), plan::DECLICK_MS as i64)
    } else {
        let target = b.lufs - 4.0;
        let lift = (target - p.first).min(18.0);
        if lift < 3.0 || start_ms + p.length > m.duration_ms { return false; }
        (p.length, target, lift, plan::MIN_FADE_MS)
    };
    let window = Window { start_ms, end_ms: start_ms + length };
    let to_db = (target - p.peak).clamp(0.0, from_db);
    m.opening = Some(Opening::Lead { window, from_db, to_db });
    m.in_fade_end_ms = m.in_fade_end_ms.min(start_ms + fade);
    true
}

/// The first few words can be too soft to identify. When a vocal
/// starts inside the quiet phrase, keep that phrase together.
pub(super) fn protect(b: &mut TrackAnalysis) {
    let start = b.silence_start_ms;
    if !b.vocals.is_empty() || b.vocal_end_ms == 0 || b.vocal_start_ms <= start + 600 || b.vocal_start_ms > start + 9000
    {
        return;
    }
    let Some(edge) = &b.head else { return };
    let head = Levels {
        start: 0,
        data: &edge.levels,
    };
    if Pickup::phrase(&head, start).is_some_and(|p| b.vocal_start_ms < start + p.length - 300) {
        b.vocal_start_ms = start;
    }
}

/// A structural stop can precede a sustained final word. Only move a
/// fade across a stop when the audio itself falls there.
struct Stop {
    last: f32,
    release: i64,
}

impl Stop {
    fn measured(a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<Self> {
        let stop = a.stop_ms;
        if stop <= 0 || a.gap_ms > 0 || !a.vocals.is_empty() || !b.vocals.is_empty() {
            return None;
        }
        let release = (a.silence_end_ms - stop).min(1000);
        if release < 0 || a.vocal_end_ms > stop + release || stop + release > room.out_dur {
            return None;
        }
        let tail = Levels::outro(a)?;
        let last = tail.db(stop - 1000, 5)?;
        if tail.db(stop + STEP, 3).is_some_and(|db| db > last - 10.0) {
            return None;
        }
        Some(Self { last, release })
    }
}

/// An exposed pickup under a band that stops cold. Waiting for the
/// last syllable here would leave no music to crossfade with. Leave
/// timed lyrics to the word planner.
pub(in super::super) fn across_stop(
    a: &TrackAnalysis,
    b: &TrackAnalysis,
    room: Room,
    s: &AutoMixSettings,
) -> Option<TransitionPlan> {
    let stop = a.stop_ms;
    if !s.filter_effects || stop <= 0 {
        return None;
    }
    let cue = b.silence_start_ms;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let pickup = Pickup::phrase(&head, cue)?;
    let Stop { last, release } = Stop::measured(a, b, room)?;
    if last < pickup.peak + 5.0 || !sings_before(b, (cue + pickup.length + 500) as f64) {
        return None;
    }

    let landing = pickup.landing(a, b, last).filter(|&over| {
        s.beat_match && over + release <= room.max_len && cue + over + release <= room.in_dur
            && stop - over >= a.silence_start_ms
    });
    // Without a clear drum entrance let the soft line stand alone
    // for a moment. Play the release of the outgoing note either way.
    let overlap = landing.unwrap_or_else(|| (pickup.length - 800).min(4500));
    let length = (pickup.length + 600).max(overlap + release);
    if overlap < 1500 || stop - overlap < a.silence_start_ms
        || length > room.max_len || cue + length > room.in_dur {
        return None;
    }
    let mut m = plan::blank(TransitionKind::MixRampFade, stop - overlap, cue, length, "quiet pickup under the last phrase".into());
    m.in_gain_db = plan::loudness_trim(Some(a), Some(b), s).clamp(-4.0, 6.0);
    m.in_fade_end_ms = if landing.is_some() { length } else { overlap };
    let fall = if landing.is_some() { 1200 } else { 2400 };
    m.out_fade_start_ms = (overlap - fall).max(0);
    m.out_fade_end_ms = overlap + release;
    m.low_pass = Some(plan::low_pass(m.out_fade_start_ms, m.out_fade_end_ms, plan::SWEEP_TO_HZ_SOFT));
    // A soft final note may already be receding when the incoming
    // syllable peaks. Keep it audible without matching the band.
    let target = pickup.band.min(-15.0).min(last + 4.0);
    m.opening = Some(Opening::Lead {
        window: Window { start_ms: 0, end_ms: pickup.length },
        from_db: (target - pickup.first).clamp(0.0, 18.0),
        to_db: (target - pickup.peak).clamp(0.0, 18.0),
    });
    m.takeover_ms = super::takeover(&m, a, b);
    Some(m)
}

/// An incoming deck delayed until a cold stop can leave an entire
/// crossfade over silence. Keep both main faders moving over the music.
/// Only replace an ordinary fade or wash, after comparing the moves.
pub(in super::super) fn blend_before_stop(
    p: &TransitionPlan,
    a: &TrackAnalysis,
    b: &TrackAnalysis,
    room: Room,
    s: &AutoMixSettings,
) -> Option<TransitionPlan> {
    if !s.filter_effects || !matches!(p.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || p.opening.is_some() || a.stop_ms - p.out_start_ms - p.in_fade_start_ms > 1400 {
        return None;
    }
    let Stop { last, release } = Stop::measured(a, b, room)?;
    let cue = b.silence_start_ms;
    let head = Levels { start: 0, data: &b.head.as_ref()?.levels };
    let bar = (plan::bar_ms(a) as i64).clamp(1500, 3000);
    let trim = plan::loudness_trim(Some(a), Some(b), s).clamp(-4.0, 6.0);
    let short = bar.clamp(1600, 2300);
    let close = plan::sings_after(a, (a.stop_ms - bar) as f64) && sings_before(b, (cue + bar) as f64);
    let mut over = if close { short } else { (bar * 3 / 2).clamp(2200, 4000) };
    // If the opening is quiet, approach its first chord. Don't bring
    // the next singer forward over the end of the last phrase.
    if !sings_before(b, (cue + over) as f64) && head.db(cue, 5)? < last - 8.0 {
        let limit = if b.vocal_end_ms > 0 { (b.vocal_start_ms - cue - 300).min(7000) } else { 7000 };
        if let Some(hit) = (over..=limit).step_by(STEP as usize).find(|&at| {
            head.db(cue + at, 2).is_some_and(|db| db > last - 6.0)
        }) {
            over = over.max(hit - 500);
        } else if head.db(cue + over - 1000, 5)? < last - 18.0 {
            // A quiet instrumental may never reach the band's level.
            // Overlap its first audible chord, allowing for the trim
            // that will apply when the other deck lets go.
            if let Some(chord) = (over..=limit).step_by(STEP as usize).find(|&at| {
                head.db(cue + at, 2).is_some_and(|db| db + trim >= last - 12.0)
            }) {
                over = (chord + STEP).min(limit);
            }
        }
    }
    if s.beat_match && !close {
        let offset = a.outro_beats.iter().rev().filter(|x| x.sure).map(|x| a.stop_ms - x.at_ms)
            .find(|dt| (0..=1300).contains(dt));
        if let Some(offset) = offset {
            // Only align one attack. Don't infer a tempo lock.
            let hit = b.intro_beats.iter().filter(|x| x.sure).map(|x| (x.at_ms - cue + offset, x.downbeat))
                .filter(|&(t, _)| t >= 1800 && (t - over).abs() <= 650)
                .min_by_key(|&(t, down)| (t - over).abs() + if down { 0 } else { 250 });
            if let Some((t, _)) = hit {
                over = t;
            }
        }
    }
    // A longer fade or a nearby downbeat can bring in a second voice
    // that was outside the first bar. Shorten it if the instrumental
    // alone can carry a fade. Otherwise keep music under the last word.
    let room_for_voices = a.stop_ms - a.vocal_end_ms + (b.vocal_start_ms - cue).max(0);
    let sung = a.vocal_end_ms > 0 && b.vocal_end_ms > cue;
    if sung && room_for_voices >= 1600 {
        over = over.min(room_for_voices);
    } else if sung && plan::moves::lead_voice(&a.outro_bars, (a.stop_ms - 2 * STEP) as f64)
        && plan::moves::lead_voice(&b.intro_bars, (b.vocal_start_ms + 3 * STEP) as f64)
        && b.intro_beats.iter().any(|hit| hit.sure && (0..=STEP).contains(&(hit.at_ms - cue)))
    {
        // A strong attack under a second lead gives us a place to cross
        // in one beat. With a soft pickup, keep the full musical overlap.
        let beat = (bar / plan::bar_beats(a)).clamp(400, 600);
        over = over.min((room_for_voices + beat).max(400));
    }
    // Spoken lines may have no attack to align. Cross sooner only if
    // the opening can carry the music without a loudness boost.
    if let Some(cross) = plan::voice_crossfade_ms(a, b, cue).filter(|_| over > room_for_voices) {
        let target = cross + (a.stop_ms - a.vocal_end_ms).max(0);
        if target < over && head.db(cue + target - 4 * STEP, 4).is_some_and(|db| db + trim.min(0.0) >= last - 6.0) {
            over = target;
        }
    }
    let voice = plan::sings_after(a, (a.stop_ms - over) as f64);
    let length = over + release;
    let blocks = (over / STEP).min(5);
    if last < -30.0 || head.db(cue + over - blocks * STEP, blocks)? + trim < last - 18.0
        || length > room.max_len || a.stop_ms - over < a.silence_start_ms || cue + length > room.in_dur {
        return None;
    }
    let mut m = plan::blank(TransitionKind::MixRampFade, a.stop_ms - over, cue, length, "crossfade before the last hit".into());
    m.in_gain_db = trim;
    m.out_fade_start_ms = if voice { (over - 1900).max(0) } else { 0 };
    m.in_fade_end_ms = over;
    m.low_pass = Some(plan::low_pass(m.out_fade_start_ms, length, plan::SWEEP_TO_HZ_SOFT));
    if sung && over > room_for_voices {
        m.vocal_duck = Some(VocalDuck { until_ms: length, release_ms: 850, db: -8.0, hz: plan::VOCAL_DUCK_HZ });
    }
    // The last note may already be losing half its power in a second.
    // Cutting the bass at the midpoint then leaves a hole if the next
    // song is still in a quiet pickup. Let the faders carry that decay.
    let fading = Levels::outro(a).and_then(|tail| tail.db(a.stop_ms - 2000, 5))
        .is_some_and(|earlier| earlier >= last + 3.0);
    let quiet = head.db(cue + over / 2 - 2 * STEP, 4)
        .is_some_and(|db| db + m.in_gain_db <= last - 6.0);
    if !fading || !quiet {
        plan::hand_over_bass_in_fade(&mut m, s);
    }
    Some(m)
}

/// When the next vocal starts with the band, its instrumental pickup
/// can already play under the conversation. Delay only the gain lift.
pub(super) fn under_speech(
    a: &TrackAnalysis,
    b: &TrackAnalysis,
    head: &Levels,
    cue: i64,
    end: i64,
    room: Room,
) -> Option<TransitionPlan> {
    let p = Pickup::phrase(head, cue)?;
    if sings_before(b, (cue + p.length - 300) as f64) {
        return None;
    }
    let answer = (plan::bar_ms(a) * 0.5).round().clamp(600.0, 1000.0) as i64;
    let length = p.length + answer;
    let at = end - length;
    let last = a.vocal_end_ms - at;
    if last < 900 || p.length - last < 1500 || at < a.silence_start_ms
        || length > room.max_len || cue + length > room.in_dur || end > room.out_dur
    {
        return None;
    }
    let mut m = plan::blank(TransitionKind::MixRampFade, at, cue, length, "instrumental pickup under a spoken ending".into());
    m.in_fade_end_ms = p.length - (p.length - last) / 2;
    m.out_fade_start_ms = last;
    m.low_pass = Some(plan::low_pass(last, length, plan::SWEEP_TO_HZ_SOFT));
    let to_db = (p.band.min(-15.0) - p.peak).clamp(0.0, 12.0);
    m.opening = Some(Opening::Lead {
        window: Window { start_ms: last, end_ms: p.length },
        from_db: (p.band - p.first).clamp(to_db, to_db + 3.0),
        to_db,
    });
    Some(m)
}

/// At normal speed the song's entrance maps directly to the fader
/// clock. Keep other moves, recorded lyrics and their timing intact.
/// Return whether the reverb send has already been primed.
pub(super) fn support(
    m: &mut TransitionPlan,
    a: &TrackAnalysis,
    b: &TrackAnalysis,
    head: &Levels,
    tail: &Levels,
    room: Room,
) -> bool {
    if !matches!(
        m.kind,
        TransitionKind::MixRampFade | TransitionKind::ReverbWash | TransitionKind::FilterRide
    ) || m.in_fade_start_ms != m.in_delay_ms
        || m.in_fade_end_ms <= m.in_fade_start_ms
        || !a.vocals.is_empty()
        || !b.vocals.is_empty()
        || m.opening.is_some()
    {
        return false;
    }
    let Some(p) = Pickup::phrase(head, m.in_start_ms) else {
        return false;
    };
    let band = m.in_start_ms + p.length;
    // Let the pickup approach the first full second of the band. Even
    // whispered lines should leave room for that first chord to land.
    let to_db = (p.band.min(-10.0) - p.peak).min(20.0);
    if to_db < 3.0 || !sings_before(b, band as f64) {
        return false;
    }

    // Do not turn up a second singer over the outgoing one. A plain
    // entrance can wait. A filter or bass swap already has a clock, so
    // in that case only the gain waits.
    let at = m.in_delay_ms;
    let last = (a.vocal_end_ms - m.out_start_ms).min(m.out_fade_end_ms);
    let until = last.max(m.vocal_duck.map_or(0, |d| d.until_ms));
    let begin = if until > at + 300 { until } else { at };
    let free = m.kind != TransitionKind::FilterRide
        && m.in_low_pass.is_none()
        && m.in_high_pass.is_none()
        && m.bass_swap.is_none()
        && m.held_back.is_none()
        && m.mid_dip.is_none()
        && m.highs_in.is_none()
        && m.out_tail.is_none();
    let exposed = sings_before(b, (band - 300) as f64);
    let wait = free && exposed;
    // A recorded fade can carry on for several seconds past the last
    // audible word. Overlap the quiet part, leaving the outgoing fader
    // alone. Let the next band enter only after the entire line.
    let free_entry = free || (begin == at && m.in_fade_end_ms - at <= 600);
    let earlier = if exposed && free_entry && a.stop_ms == 0 && a.gap_ms == 0 && m.kind == TransitionKind::MixRampFade {
        p.under_fade(tail, m.out_start_ms, begin)
    } else {
        None
    };
    let begin = earlier.unwrap_or(begin);
    let shift = if wait || earlier.is_some() { begin - at } else { 0 };
    let end = at + shift + p.length;
    let target = (end + 600).max(m.duration_ms + shift.max(0));
    if end - begin < 900 || target > room.max_len || m.in_start_ms + target - at - shift > room.in_dur {
        return false;
    }
    let Some(first) = head.db(m.in_start_ms + begin - at - shift, 5) else {
        return false;
    };
    let Some(before) = tail.db(m.out_start_ms + begin - 1000, 5) else {
        return false;
    };
    let from_db = (p.band.min(-13.0) - p.first).max(to_db).min(before + 5.0 - first).clamp(0.0, 20.0);
    if earlier.is_some() {
        // The two leads no longer compete. Release the midrange cut
        // before it makes the pickup quieter for a second time.
        m.mid_dip = None;
        if let Some(duck) = &mut m.vocal_duck {
            duck.until_ms = duck.until_ms.min(begin);
            duck.release_ms = 900;
            duck.db = duck.db.max(-8.0);
        }
    }
    m.in_delay_ms += shift;
    m.in_fade_start_ms += shift;
    m.in_fade_end_ms += shift;
    m.lengthen(target);
    m.opening = Some(Opening::Lead {
        window: Window {
            start_ms: begin,
            end_ms: end,
        },
        from_db,
        to_db,
    });

    // A cold stop needs a little of the preceding chord in the room.
    // Prime the send without moving the incoming voice.
    if free
        && m.kind == TransitionKind::MixRampFade
        && a.stop_ms == m.out_start_ms
        && a.stop_ms > 0
        && m.in_delay_ms == 0
        && m.out_fade_start_ms == 0
        && m.vocal_duck.is_none()
    {
        let lead = 1200
            .min(room.max_len - m.duration_ms)
            .min(m.out_start_ms - a.silence_start_ms);
        if lead > 600 {
            preroll(m, lead);
            return true;
        }
    }
    false
}

/// A singer can need the fader back before a second chord. Release
/// during the first chord's decay. Leave instrumental breaks to settle(),
/// which can hold through the next attack.
pub(super) fn accent(m: &TransitionPlan, head: &Levels, b: &TrackAnalysis, room: Room) -> Option<FaderRide> {
    if !b.vocals.is_empty()
        || !matches!(
            m.kind,
            TransitionKind::MixRampFade | TransitionKind::ReverbWash | TransitionKind::FilterRide
        )
    {
        return None;
    }
    let p = Pickup::phrase(head, m.in_start_ms)?;
    let band = m.in_start_ms + p.length;
    if !sings_before(b, (band + 3200) as f64) {
        return None;
    }
    let drop = p.band - head.db(band + 1200, 4)?;
    let at = m.in_delay_ms + p.length;
    let start_ms = at + 150;
    let end_ms = start_ms + 800;
    if drop < 6.0 || start_ms > m.duration_ms || band + (end_ms - at) > room.in_dur {
        return None;
    }
    // Let a fade that already attenuates the attack do the work.
    if super::deck_gains(m)(at as f64).1 < 0.7 {
        return None;
    }
    Some(FaderRide {
        approach: Some(Window { start_ms: at - 300, end_ms: at }),
        window: Window { start_ms, end_ms },
        outgoing: false,
        // The release stays within 5 dB per second.
        db: -(drop * 0.4).min(4.0),
    })
}
