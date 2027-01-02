//! Compare ways into the chosen phrase using the recorded sound
//! immediately around the downbeat.

use super::{BASS_CUT_HZ, DECLICK_MS, MIN_FADE_MS, Room, bridge, forecast::forecast, low_pass, moves, sings_after, soften};
use crate::types::{AutoMixSettings, Band, BassSwap, Echo, Edge, FaderRide, HighsIn, Reverb, Sweep, TrackAnalysis, TransitionKind, TransitionPlan, Window};

/// A choice deferred until the phrase has won. Changing the score of
/// the phrase itself can put the handoff on a different downbeat.
#[derive(Clone, Copy)]
pub(super) enum Entrance {
    Hit { at: i64, beat: i64 },
    FirstWord,
    Reply { beat: i64 },
    Start { at: i64, beat: i64 },
    Quiet { advance: i64, sustain: i64 },
    Riff { at: i64, beat: i64, start: i64 },
}

/// A fading refrain may have been shortened to its last full bar.
/// Don't start its next line just to cut it off. If the preceding
/// downbeat is a clean exit, keep the same entrance there.
pub(super) fn before_refrain(choices: &[moves::Segue], scores: &[super::SwitchScore], best: &super::SwitchScore, a: &TrackAnalysis) -> Option<usize> {
    let chosen = &choices[best.index];
    let accent = |s: &moves::Segue| match s.entrance? {
        Entrance::Start { at, beat } | Entrance::Hit { at, beat } => Some((at, beat)),
        _ => None,
    };
    let (at, beat) = accent(chosen)?;
    let m = &chosen.plan;
    let exit = m.out_start_ms + at;
    let bar = beat * super::bar_beats(a);
    if m.reverb.is_none() || m.out_fade_end_ms > at + beat / 2 || a.exit_ms <= 0
        || (exit - bar).abs_diff(a.exit_ms) > (beat / 3) as u64 || sings_after(a, exit as f64) { return None; }
    let voice = |ms| moves::sings_over(a, a.tail.as_ref(), true, ms as f64, moves::LEAD_UNDER_DB + 3.0);
    if voice(exit) != Some(true) || voice(exit + beat / 2) != Some(true) { return None; }
    scores.iter().find_map(|s| {
        let earlier = &choices[s.index];
        let (t, _) = accent(earlier)?;
        let p = &earlier.plan;
        let cut = p.out_start_ms + t;
        (s.gap <= best.gap && s.score + moves::CUT_HUSH_COST >= best.score
            && p.reverb.is_some() && p.in_start_ms == m.in_start_ms && p.in_delay_ms == m.in_delay_ms && t == at
            && cut.abs_diff(exit - bar) < (beat / 4) as u64 && !sings_after(a, cut as f64)
            && voice(cut) == Some(false) && voice(cut + beat / 2) == Some(false)).then_some(s.index)
    })
}

/// When the last bar has already faded below the incoming guitar,
/// try ending on the preceding downbeat. Only use a bar that passed
/// the same phrase, skip, vocal and timing checks for this pickup.
pub(super) fn earlier_bar<'a>(chosen: &moves::Segue, allowed: impl Iterator<Item = &'a moves::Segue>, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<Entrance> {
    let Entrance::Hit { at, beat } = chosen.entrance? else { return None };
    let m = &chosen.plan;
    let hit = m.in_start_ms + at - m.in_delay_ms;
    let bar = beat * super::bar_beats(a);
    let exit = m.out_start_ms + at;
    if m.fader_ride?.db <= 0.0 || m.bass_swap.is_none() || at - m.in_delay_ms < 2 * bar
        || m.out_fade_start_ms != at || m.out_fade_end_ms < at + 2 * beat
        || !moves::no_drums(b, m.in_start_ms as f64, hit as f64) { return None; }
    let previous = allowed.filter_map(|q| {
        let Entrance::Hit { at: t, .. } = q.entrance? else { return None };
        let p = &q.plan;
        (at == t && m.in_start_ms == p.in_start_ms && m.in_delay_ms == p.in_delay_ms
            && p.out_start_ms.abs_diff(m.out_start_ms - bar) < (beat / 4) as u64
            && !sings_after(a, p.out_start_ms as f64)).then_some(p.out_start_ms)
    }).next()?;
    let early = bridge::hit_levels(a, b, previous + at, hit)?;
    let late = bridge::hit_levels(a, b, exit, hit)?;
    if early.attack.abs() > 3.0 || early.ending - late.ending < 3.0 { return None; }
    Some(Entrance::Riff { at, beat, start: previous })
}

/// A reverb tail extends the clock, but cannot prepare the next riff.
/// If both bands sustain, let the new one enter under the old one.
/// Keep the first word, isolated hits and prepared pickups as played.
pub(super) fn ease_riff(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let at = m.in_fade_end_ms;
    if m.kind != TransitionKind::ReverbWash || m.in_fade_start_ms != m.in_delay_ms
        || !(1..=DECLICK_MS as i64).contains(&(at - m.in_delay_ms))
        || m.opening.is_some() || m.in_loop.is_some() || m.out_loop.is_some() || m.out_tail.is_some()
        || m.tempo_ratio != 1.0 || m.bend.is_some() || m.out_glide.is_some() || !m.in_rates.is_empty() || !m.out_rates.is_empty()
        || m.roll.is_some() || m.brake.is_some() || m.echo.is_some() || m.out_unsung_from_ms.is_some()
        || m.reverb.is_some_and(|r| r.freeze_ms != 0 || r.fill_break)
        || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return; }
    let beat = (super::bar_ms(a) / super::bar_beats(a) as f64).round().clamp(300., 750.) as i64;
    let exit = m.out_start_ms + at;
    let cue = m.in_start_ms + at - m.in_delay_ms;
    let (Some(tail), Some(head)) = (bridge::Levels::outro(a), bridge::Levels::intro(b)) else { return };
    let span = 2 * beat;
    if super::sings_before(b, (cue + span) as f64) || (0..span).step_by(STEP as usize).any(|t| {
        moves::sings_over(b, b.head.as_ref(), false, (cue + t) as f64, moves::LEAD_UNDER_DB) != Some(false)
            || head.db(cue + t, 1).is_none_or(|db| db < b.lufs - 9.0)
    }) { return; }

    let held = m.out_fade_start_ms == at && m.out_fade_end_ms >= at + 2 * span;
    if held {
        // A chord carrying the opening gives us two beats to bring it up.
        if tail.db(exit, span / STEP).is_none_or(|db| db < a.lufs - 12.0)
            || m.fader_ride.is_some_and(|r| r.outgoing || r.db > 0.0 || r.approach.is_some()) { return; }
    } else {
        // When the band plays right to a cold stop, share just its last
        // beat. Two drummers at different tempos must not run together.
        if a.stop_ms <= 0 || a.stop_ms.abs_diff(exit) > beat as u64 || m.out_fade_end_ms.abs_diff(at) > STEP as u64
            || m.in_delay_ms < beat || m.reverb.is_none() || m.fader_ride.is_some() || m.bass_swap.is_some()
            || m.in_start_ms > b.silence_start_ms + STEP || sings_after(a, (exit - beat) as f64)
            || (1..=beat).step_by(STEP as usize).any(|t| {
                tail.db(exit - t - STEP / 2, 1).is_none_or(|db| db < a.lufs - 6.0)
                    || moves::sings_over(a, a.tail.as_ref(), true, (exit - t) as f64, moves::LEAD_UNDER_DB) != Some(false)
            }) { return; }
    }
    let mut next = m.clone();
    if held {
        next.in_fade_end_ms += span;
        next.opening = Some(crate::types::Opening::Ramp { from_db: -6.0 });
    } else {
        next.in_delay_ms -= beat;
        next.in_fade_start_ms = next.in_delay_ms;
        next.out_fade_start_ms = at - beat;
        next.fade_curve = crate::types::FadeCurve::EqualPower;
    }
    let (Some(old), Some(new)) = (forecast(m, a, b, at), forecast(&next, a, b, at)) else { return };
    if new.dip > old.dip + 0.5 || new.peak > old.peak + 0.5 || new.cost() > old.cost() + 0.5 { return; }
    next.takeover_ms = bridge::takeover(&next, a, b);
    next.reason += ", easing the riff over the ending";
    *m = next;
}

impl Entrance {
    pub(super) fn shape(self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) {
        self.on_recording(m, a, b, room, s, a);
    }

    /// The search can leave on a bar where a fade begins. When moving a
    /// pickup across that bar, look for a final word in the full recording.
    pub(super) fn on_recording(self, m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, recording: &TrackAnalysis) {
        if let Self::Start { beat, .. } = self {
            if let Some(next) = super::quiet::into_verse(m, recording, b, room, beat) {
                *m = next;
                return;
            }
        }
        match self {
            Self::Hit { at, beat } => {
                meet_stop(m, a, room, at, beat);
                if let Some(next) = dry_pickup(m, a, b, room, at, beat) {
                    *m = next;
                } else {
                    shape_hit(m, a, b, room, s, at, beat);
                }
            }
            Self::Reply { beat } => answer_word(m, a, b, room, beat),
            Self::FirstWord => {
                if let Some(next) = super::word::over_ending(m, a, b, room) {
                    *m = next;
                    m.reason += ", holding the accompaniment through the breath";
                }
            }
            Self::Riff { at, beat, start } => trade_bars(m, a, b, at, beat, start),
            Self::Quiet { advance, sustain } => carry_chord(m, advance, sustain),
            Self::Start { at, beat } if m.reverb.is_some() => {
                if attack_after(b, m.in_start_ms, beat + STEP).is_some_and(|lag| lag < STEP) {
                    meet_stop(m, a, room, at, beat);
                } else {
                    quiet_attack(m, a, b, room, at, beat);
                }
            }
            Self::Start { beat, at } => {
                if let Some(next) = super::quiet::under_ending(m, a, b, room, beat) {
                    *m = next;
                } else if let Some(r) = over_rests(m, a, b, room) {
                    m.lengthen(moves::ring_end(r));
                    m.reverb = Some(r);
                    m.reason += ", holding the chord between attacks";
                } else {
                    start_on_beat(m, recording, b, room, at);
                }
            }
        }
    }
}

/// Let a drum count-in announce the new tempo. A longer pickup can
/// span the outgoing phrase only if it still has enough energy to
/// carry both beats. Leave room around a singer's last word.
fn drum_pickup(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64, beat: i64) -> Option<()> {
    use super::ear::{BAND, BASS, DRUMS, VOICE};

    let cue = m.in_start_ms;
    let down = b.intro_beats.iter().find(|x| x.downbeat && x.at_ms >= cue)?;
    let lead = down.at_ms - cue;
    let delay = at - lead;
    if !down.sure || !(beat + 40..=5 * beat / 2).contains(&lead) || delay < 0
        || m.duration_ms - delay > room.max_len || cue + m.duration_ms - delay > room.in_dur
        || !b.intro_beats.iter().any(|x| x.sure && (cue..down.at_ms).contains(&x.at_ms)) { return None; }

    // Require drums on the pickup and a new sustained part on the
    // downbeat. A weak drum estimate alone can't move a sung entrance.
    let first = usize::try_from((cue + STEP / 2).div_euclid(STEP)).ok()?;
    let hit = usize::try_from((down.at_ms + STEP / 2).div_euclid(STEP)).ok()?;
    let head = b.head.as_ref()?;
    let db = |part, range: std::ops::Range<usize>| {
        let v = head.part(part).get(range)?;
        Some((10.0 * (v.iter().map(|&x| super::edge_power(x)).sum::<f64>() / v.len() as f64).log10()) as f32 - b.lufs)
    };
    if db(DRUMS, first..hit)? < -12.0 || db(VOICE, first..hit)? > -16.0 || db(BAND, first..hit)? > -13.0 { return None; }
    let arrives = |part| {
        let after = db(part, hit..hit + 4)?;
        Some(after >= -13.0 && after - db(part, first..hit)? >= 6.0)
    };
    if !arrives(BAND)? && !arrives(BASS)? { return None; }

    let end = m.out_start_ms + at;
    if sings_after(a, (end - lead) as f64) || (end - lead..end).step_by(STEP as usize).any(|t| {
        moves::sings_over(a, a.tail.as_ref(), true, t as f64, moves::LEAD_UNDER_DB) != Some(false)
    }) { return None; }
    let tail = bridge::Levels::outro(a)?;
    let blocks = lead / STEP;
    let last = tail.db(end - lead, blocks)?;
    let opening = bridge::Levels::intro(b)?.db(cue, blocks)? + m.in_gain_db;
    if last - opening > 8.0 || opening - last > 5.0 { return None; }
    if lead > 2 * beat {
        // A loud last chord alone doesn't support a second rhythm.
        // Require motion on both beats, with no rest between them.
        if !moves::drums_on(a, (end - lead) as f64, (end - beat) as f64)
            || !moves::drums_on(a, (end - beat.min(2 * STEP)) as f64, end as f64) { return None; }
        for i in 1..=blocks {
            if tail.db(end - i * STEP, 1)? < a.lufs - 0.5 { return None; }
        }
    } else {
        // A single pickup works in the space left by a receding
        // beat. Two attacks a fraction of a beat apart sound rushed.
        if last > a.lufs || last - opening > 4.0 { return None; }
        let stops = a.stop_ms > 0 && a.stop_ms.abs_diff(end) <= (beat / 2) as u64;
        if !stops && last - tail.db(end + STEP, 3)? < 3.0 { return None; }
        let fill = end - 3 * beat / 4..end - beat / 4;
        if a.outro_beats.iter().any(|x| x.sure && fill.contains(&x.at_ms))
            && moves::drums_on(a, (end - beat) as f64, end as f64) { return None; }
    }
    let swap = m.bass_swap.as_mut()?;
    swap.at_ms = delay;
    swap.len_ms = lead;
    m.in_delay_ms = delay;
    m.in_fade_start_ms = delay;
    m.in_fade_end_ms = at - beat;
    m.reason.push_str(", counting the drums into the last beat");
    Some(())
}

/// Shape an entrance played from the beginning of the recording.
fn start_on_beat(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64) -> Option<()> {
    if m.kind != TransitionKind::ReverbWash || m.in_fade_end_ms != at || m.out_fade_start_ms != at
        || at - m.in_delay_ms > DECLICK_MS as i64 || m.bass_swap.is_none() || m.fader_ride.is_some()
        || m.in_eq.is_some() || m.highs_in.is_some() || m.opening.is_some() || m.in_loop.is_some()
        || !(-55.0..0.0).contains(&a.lufs) || !(-55.0..0.0).contains(&b.lufs) { return None; }
    let beat = (super::bar_ms(b) / super::bar_beats(b) as f64).round().clamp(300.0, 760.0) as i64;
    if at + 2 * beat > m.duration_ms { return None; }
    if drum_pickup(m, a, b, room, at, beat).is_some() { return Some(()); }
    let last = bridge::Levels::outro(a)?.db(m.out_start_ms + at - 4 * STEP, 4)?;
    let head = bridge::Levels::intro(b)?.db(m.in_start_ms, 5)?;
    // A single rest at the end of a phrase can magnify the jump.
    // Ask both the recordings and the mixed signal for a clear rise.
    let contrast = head + m.in_gain_db - last;
    if contrast < 7.0 { return None; }
    let step = super::forecast::impact(m, a, b, at)? as f32;
    // Leave the attack on beat one. The loudness match is already
    // gliding, so returning another large cut quickly sounds like
    // someone turning the volume up in the middle of the riff.
    let room = m.duration_ms + crate::automix::mixer::SOLO_RELEASE_MS - at;
    let cut = ((step.min(contrast) - 3.5) * 0.65).clamp(1.5, 4.0).min(room as f32 / 1_450.0);
    if cut < 1.5 { return None; }
    let end_ms = at + (5 * beat).max((cut * 1_450.0) as i64).min(room);
    m.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: at, end_ms }, db: -cut });
    m.reason.push_str(", easing the level over the opening riff");
    Some(())
}

/// One more beat of a grid can fall in the silence after a hard
/// stop. Keep the chosen attack, but put it where the band stops.
/// A pickup already running under that last beat has its own timing.
fn meet_stop(m: &mut TransitionPlan, a: &TrackAnalysis, room: Room, at: i64, beat: i64) {
    let Some(stop) = super::Ending::of(a, room.out_dur).stop else { return };
    let gap = m.out_start_ms + at - stop as i64;
    if m.reverb.is_none_or(|r| r.freeze_ms != 0 || r.fill_break) || m.opening.is_some()
        || m.in_delay_ms < at - DECLICK_MS as i64 || gap < (beat / 2).max(STEP) || gap > 2 * beat
        || m.out_start_ms - gap < a.silence_start_ms || sings_after(a, stop)
        || a.vocals.last().is_some_and(|v| v.end_ms > stop as i64) { return; }
    // A cold stop is measured to the nearest 100 ms. Leave a
    // consonant at the edge of that measurement time to finish.
    let word = moves::sings_over(a, a.tail.as_ref(), true, stop - STEP as f64 / 2.0, moves::LEAD_UNDER_DB) == Some(true);
    m.out_start_ms -= gap - if word { STEP / 3 } else { 0 };
    m.reason += ", on the last stroke";
}

/// Time of the first audible attack relative to the cue. A lyric can
/// mark a breath well before the first sound. Keep the whole recording
/// from the cue, including a quiet consonant before the attack.
pub(super) fn attack_after(b: &TrackAnalysis, cue: i64, limit: i64) -> Option<i64> {
    let head = b.head.as_ref()?;
    let first = usize::try_from(cue / STEP).ok()?;
    let loud = |&x: &u8| -0.5 * f32::from(x) > b.lufs - moves::LEAD_UNDER_DB;
    let i = head.levels.get(first..)?.iter().take(2 + (limit / STEP) as usize).position(loud)?;
    let delay = ((first + i) as i64 * STEP - cue).max(0);
    (delay <= limit).then_some(delay)
}

/// Where a recording stops cold, a few hundred ms of ring-out
/// may be all that's left. Count back from the first audible note
/// so the quiet lead-in runs under the band. An isolated vocal tag
/// needs the opposite treatment: keep its place and let the last
/// chord decay into the space after it.
pub(super) fn at_stop(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings) {
    let stop = a.stop_ms;
    let cue = m.in_start_ms;
    let delay = m.in_delay_ms;
    let ring = m.out_fade_end_ms - delay;
    if stop <= 0 || m.out_start_ms + delay != stop || m.out_fade_start_ms != delay
        || m.in_fade_start_ms != delay || m.in_fade_end_ms != delay + MIN_FADE_MS
        || !(MIN_FADE_MS..=2_000).contains(&ring) || a.lufs <= -60.0 || b.lufs <= -60.0
        || !matches!(m.kind, TransitionKind::MixRampFade | TransitionKind::ReverbWash)
        || m.opening.is_some() || m.bass_swap.is_some() || m.out_tail.is_some() || m.vocal_duck.is_some()
        || m.fader_ride.is_some_and(|r| r.outgoing || r.approach.is_some())
        || m.reverb.is_some_and(|r| r.fill_break || r.freeze_ms != 0) { return; }
    let beat = (super::bar_ms(a) / super::bar_beats(a) as f64).round() as i64;
    let Some(lead) = attack_after(b, cue, 2_000) else { return };
    if !(300..=900).contains(&beat) || sings_after(a, stop as f64) { return; }
    let Some(head) = bridge::Levels::intro(b) else { return };
    let voice = super::sings_before(b, (cue + lead + beat) as f64)
        || moves::lead_from(b, cue).is_some_and(|t| t < cue + lead + beat);
    let advance = if lead >= STEP && !voice {
        lead + beat.min(450)
    } else if lead == 0 && voice && head.db(cue + 2 * STEP, 2).is_some_and(|level| level < b.lufs - 30.0) {
        0
    } else {
        return;
    };
    let at = advance.max(2 * beat);
    let send = Window { start_ms: at - 2 * beat, end_ms: at };
    let room_tail = Reverb {
        send, decay_s: 6.0, wet_db: -6.0, low_cut_hz: 340.0, freeze_ms: 0,
        fill_break: false, phrase_db: None, landing_db: None,
    };
    let length = moves::ring_end(room_tail);
    if stop - at < a.silence_start_ms || length > room.max_len || cue + length > room.in_dur
        || s.previous == Some(TransitionKind::ReverbWash) { return; }
    let mut next = super::blank(TransitionKind::ReverbWash, stop - at, cue, length, String::new());
    next.in_gain_db = m.in_gain_db;
    next.out_fade_start_ms = at - beat / 2;
    next.out_fade_end_ms = at + ring;
    next.in_delay_ms = at - advance;
    next.in_fade_start_ms = next.in_delay_ms;
    next.in_fade_end_ms = at + if advance == 0 { 2 * DECLICK_MS as i64 } else { 0 };
    next.low_pass = Some(low_pass(at - beat, next.out_fade_end_ms, 4_200.0));
    next.reverb = Some(room_tail);
    next.fader_ride = m.fader_ride.map(|mut ride| {
        ride.window.start_ms += next.in_delay_ms - delay;
        ride.window.end_ms += next.in_delay_ms - delay;
        ride
    });
    soften(&mut next);
    let Some((before, after)) = forecast(m, a, b, delay).zip(forecast(&next, a, b, at)) else { return };
    // Let the first note make an accent when it replaces a much
    // larger step out of a hole. Keep the usual limit otherwise.
    let accent = ((before.step - after.step).min(before.dip - after.dip) * 0.25).clamp(0.5, 2.0);
    if after.cost() + 0.3 < before.cost() && after.peak <= before.peak + accent {
        next.reason = if advance == 0 { "on its stop, the last chord under the opening voice" }
            else { "on its stop, bringing the first note up under the last beat" }.into();
        *m = next;
    }
}

/// Place the sound after a quiet pickup, not the file boundary, on
/// the last accent. If that accent is still going strong, let it ring
/// into the pickup. Never extend the drums through another beat.
fn quiet_attack(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64, beat: i64) {
    if m.reverb.is_none_or(|r| r.freeze_ms != 0 || r.fill_break) || m.low_pass.is_some() || m.opening.is_some()
        || m.fader_ride.is_some() || m.bass_swap.is_some() || m.out_fade_end_ms > at + beat / 2
        || at - m.in_delay_ms > DECLICK_MS as i64 || a.lufs <= -60.0 || b.lufs <= -60.0 { return; }
    let Some(lead) = attack_after(b, m.in_start_ms, beat + STEP) else { return };
    if lead < STEP || !moves::no_drums(b, m.in_start_ms as f64, (m.in_start_ms + lead) as f64) { return; }
    let end = m.out_start_ms + at;
    let Some(tail) = bridge::Levels::outro(a) else { return };
    let full = 10f64.powf(f64::from(a.lufs) / 10.0);
    let mut gap = 0;
    while gap + STEP <= beat && tail.power(end - gap - STEP / 2).is_some_and(|p| p < 0.05 * full) {
        gap += STEP;
    }
    let mut next = m.clone();
    if gap > 0 {
        // The last measured quiet block may still contain the end
        // of a word. Leave it for the natural decay of the old note.
        let advance = lead + gap - STEP;
        if advance > m.in_delay_ms || sings_after(a, (end - gap) as f64)
            || 2 * (m.duration_ms - m.in_delay_ms + advance) > room.in_dur - m.in_start_ms {
            return;
        }
        next.in_delay_ms -= advance;
        next.in_fade_start_ms -= advance;
        next.in_fade_end_ms -= advance;
    } else {
        let hold = (lead - beat / 2).max(0);
        let until = at + hold + beat;
        if m.out_start_ms + until > a.silence_end_ms.min(room.out_dur) || until > m.duration_ms
            || a.stop_ms > 0 && m.out_start_ms + until > a.stop_ms || sings_after(a, end as f64)
            || !moves::no_drums(b, m.in_start_ms as f64, (m.in_start_ms + until - m.in_delay_ms) as f64)
            || !tail.power(end + lead / 2).is_some_and(|p| p > 0.1 * full) { return; }
        next.out_fade_start_ms = at + hold;
        next.out_fade_end_ms = until;
        next.low_pass = Some(low_pass((at - beat / 3).max(0), at + beat, 3_700.0));
        // Carry the beat itself. Keep it out of the return once the
        // next song comes in, so it doesn't double the new bass.
        if let Some(r) = &mut next.reverb {
            r.send.end_ms = at;
            r.wet_db = -2.5;
            r.low_cut_hz = 340.0;
        }
        soften(&mut next);
    }
    let Some((before, after)) = forecast(m, a, b, at).zip(forecast(&next, a, b, at)) else { return };
    if after.cost() + 0.3 < before.cost() && after.peak <= before.peak + 0.5 {
        next.reason += ", carrying the quiet pickup";
        *m = next;
    }
}

/// Let one singer answer another. Move only the answering deck. The
/// quiet sound before a word can run under the outgoing release.
fn answer_word(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, beat: i64) {
    if m.kind != TransitionKind::MixRampFade || m.opening.is_some() || m.fader_ride.is_some() || m.out_tail.is_some()
        || m.in_fade_end_ms - m.in_delay_ms > beat || a.lufs <= -60.0 || b.lufs <= -60.0 { return; }
    let Some(lead) = attack_after(b, m.in_start_ms, beat) else { return };
    let attack = m.in_delay_ms + lead;
    let release = m.out_fade_start_ms;
    let end = m.out_start_ms + release;
    let Some(tail) = bridge::Levels::outro(a) else { return };
    let Some(level) = tail.power(end + STEP / 2) else { return };
    let full = 10f64.powf(f64::from(a.lufs) / 10.0);
    // Gridding a recorded fade shortens the voice marker. Retain the
    // timed ending of this word, never an entire repeated refrain.
    let word = a.vocals.last().filter(|v| v.start_ms < end && v.end_ms > end && v.end_ms <= end + beat)
        .map_or(release, |v| v.end_ms - m.out_start_ms);
    // Let an exposed new voice wait for the word to finish. A drum
    // entrance can take the beat under the end of a sustained vowel.
    let voice = b.vocal_end_ms > 0 && b.vocal_start_ms <= m.in_start_ms + beat;
    let solo = voice && moves::no_drums(b, m.in_start_ms as f64, (m.in_start_ms + beat) as f64);
    let last = if solo { word } else { word.min(release + STEP) };
    let clipped = voice && attack < last && (last > release || a.vocal_end_ms == end)
        && moves::sings_over(a, a.tail.as_ref(), true, (end - STEP / 2) as f64, moves::LEAD_UNDER_DB) == Some(true);
    let at = if clipped {
        last + STEP / 2
    } else if attack >= release + STEP && level < 0.05 * full {
        // The last accent died before the next grid line.
        release
    } else { return };
    let shift = at - attack;
    if shift.abs() > beat || m.in_delay_ms + shift < 0 || at + MIN_FADE_MS > m.out_fade_end_ms
        || m.in_fade_end_ms + shift >= m.out_fade_end_ms || m.duration_ms - m.in_delay_ms - shift > room.in_dur - m.in_start_ms {
        return;
    }
    m.in_delay_ms += shift;
    m.in_fade_start_ms += shift;
    m.in_fade_end_ms += shift;
    if clipped { m.out_fade_start_ms = last; }
    if let Some(swap) = &mut m.bass_swap { swap.at_ms = (at - swap.len_ms).max(0); }
}

fn carry_chord(m: &mut TransitionPlan, advance: i64, sustain: i64) {
    m.in_delay_ms -= advance;
    m.in_fade_start_ms -= advance;
    m.in_fade_end_ms -= advance;
    if sustain >= 2 * MIN_FADE_MS {
        let at = m.out_fade_start_ms;
        m.low_pass = Some(low_pass((at - sustain).max(0), at + (m.out_fade_end_ms - at) * 2 / 3, 2_800.0));
        soften(m);
    }
    m.out_fade_start_ms += sustain * 2 / 5;
    m.out_fade_end_ms += sustain;
    m.lengthen(m.out_fade_end_ms);
}

fn trade_bars(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, beat: i64, start: i64) {
    let mut next = m.clone();
    next.out_start_ms = start;
    next.in_fade_end_ms = next.in_delay_ms + (at - next.in_delay_ms) * 3 / 5;
    next.out_fade_start_ms = at - beat;
    next.out_fade_end_ms = at + 2 * beat;
    if let Some(h) = &mut next.high_pass {
        h.start_ms = next.out_fade_start_ms;
        h.end_ms = next.out_fade_end_ms;
    }
    if let Some(s) = &mut next.bass_swap {
        s.at_ms = at - beat;
        s.len_ms = beat;
    }
    if let Some(r) = &mut next.fader_ride {
        r.window = Window { start_ms: at - 5 * beat / 4, end_ms: at - beat / 8 };
        r.db = (r.db + 1.0).min(4.0);
    }
    soften(&mut next);
    if let Some((before, after)) = forecast(m, a, b, at).zip(forecast(&next, a, b, at)) {
        if after.cost() + 0.3 < before.cost() && after.peak <= before.peak + 0.5 {
            next.reason += ", landing a bar earlier";
            *m = next;
        }
    }
}

/// A loud bar can start with the swell leading up to its drums.
/// Don't wait for the next bar if the drummer starts partway through.
fn first_pulse(b: &TrackAnalysis, hit: i64) -> Option<i64> {
    let head = b.head.as_ref()?;
    let drums = head.part(super::ear::DRUMS);
    let bar = super::bar_ms(b).round() as i64;
    let start = usize::try_from((hit + STEP / 2) / STEP).ok()?;
    let on = |level: u8, under: f32| -0.5 * f32::from(level) >= b.lufs - under;
    if b.intro_beats.iter().any(|x| x.sure && x.at_ms.abs_diff(hit) <= STEP as u64)
        || head.levels.get(start..start + 2)?.iter().any(|&v| on(v, 4.0))
        || drums.get(start..start + 2)?.iter().any(|&v| on(v, 16.0)) { return None; }
    let first = drums.get(start..)?.windows(3).take((bar / STEP) as usize)
        .position(|w| on(w[0], 10.0) && w[1..].iter().any(|&x| on(x, 10.0)))?;
    let stroke = (start + first) as i64 * STEP + STEP / 2;
    // Let the measured drum onset place a free-time roll. Use a
    // nearby grid beat for precision, but never skip a confirmed beat.
    let nearest = b.intro_beats.iter().min_by_key(|x| x.at_ms.abs_diff(stroke))?;
    let target = if nearest.at_ms.abs_diff(stroke) <= STEP as u64 { nearest.at_ms } else { stroke };
    (target >= hit + 2 * STEP && !b.intro_beats.iter().any(|x| x.sure && (hit..target).contains(&x.at_ms))).then_some(target)
}

/// A cymbal roll can register as continuous drums several seconds
/// before anyone is playing a beat. If the first three measured
/// attacks pick up into the first bar, let that upbeat through and
/// land on the bar. Keep an unconfirmed roll on its original cue.
fn after_roll(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64, beat: i64) -> Option<TransitionPlan> {
    let exit = m.out_start_ms + at;
    // A free-time ending can flow straight into a free-time opening.
    // A steady drummer would be stranded during the roll.
    if !super::has_pulse(a, m.out_start_ms, exit) { return None; }
    let roll = m.in_start_ms + at - m.in_delay_ms;
    let mut pulses = b.intro_beats.iter().filter(|x| x.sure && x.at_ms >= roll - STEP);
    let (up, down, next) = (pulses.next()?, pulses.next()?, pulses.next()?);
    let period = down.at_ms - up.at_ms;
    if up.downbeat || !down.downbeat || next.downbeat || !(300..=900).contains(&period)
        || (next.at_ms - down.at_ms).abs_diff(period) > (period / 8) as u64
        || down.at_ms.abs_diff(b.intro_end_ms) > STEP as u64
        || !(3 * period..=10 * period).contains(&(up.at_ms - roll)) {
        return None;
    }
    let pickup = at.min(4 * period);
    let cue = down.at_ms - pickup;
    if pickup < 2 * period || cue < roll || cue - b.silence_start_ms > (moves::DRUMLESS_MS as i64).min(room.in_dur / 4)
        || super::sings_before(b, next.at_ms as f64) || moves::lead_from(b, roll).is_some_and(|t| t < next.at_ms)
        || m.duration_ms < at + 3 * period || cue + 2 * m.duration_ms > room.in_dur
        || m.echo.is_some() || m.in_low_pass.is_some() || m.fader_ride.is_some() {
        return None;
    }
    let mut build = m.clone();
    build.in_start_ms = cue;
    build.in_delay_ms = at - pickup;
    build.in_fade_start_ms = build.in_delay_ms;
    build.in_fade_end_ms = at;
    build.out_fade_start_ms = at - beat / 3 - period / 5;
    build.low_pass = Some(low_pass(at - 2 * beat, build.out_fade_end_ms.min(at + beat), 4_200.0));
    build.in_low_pass = Some(Sweep {
        start_ms: build.in_delay_ms, end_ms: at + period / 3,
        from_hz: 1_500.0, to_hz: super::SWEEP_FROM_HZ,
    });
    // Let the last stroke answer the first crash on the new clock.
    // Keep the kick out of the repeats and make room in the wash.
    build.reverb.as_mut()?.wet_db = -6.0;
    build.echo = Some(Echo {
        delay_ms: period, feedback: 0.48, wet_db: -6.0, duck: None,
        send: Some(Window { start_ms: at - period, end_ms: at }),
        band: Some(Band { low_hz: 300.0, high_hz: 5_700.0 }),
    });
    soften(&mut build);
    build.reason += ", landing on the first downbeat";
    moves::make_room(&mut build, a, b).then_some(build)
}

/// Put the drumless swell under the departing phrase, even if a
/// last voice is still finishing. Keep both sides of that phrase
/// and its timing intact.
fn into_pulse(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, at: i64, beat: i64) -> Option<TransitionPlan> {
    let hit = m.in_start_ms + at - m.in_delay_ms;
    let target = first_pulse(b, hit)?;
    let rise = target - hit;
    let exit = m.out_start_ms + at;
    let word = sings_after(a, (exit - 2 * beat) as f64);
    let lead = if word { rise } else { (rise + beat).min(at).min(target - b.silence_start_ms) };
    if lead < rise || lead > at || at < 2 * beat || sings_after(a, exit as f64)
        || super::sings_before(b, target as f64) || moves::lead_from(b, target - lead).is_some_and(|t| t < target)
        || m.high_pass.is_some() || m.bass_swap.is_some() || m.out_tail.is_some() { return None; }
    let mut next = m.clone();
    next.in_start_ms = target - lead;
    next.in_delay_ms = at - lead;
    next.in_fade_start_ms = next.in_delay_ms;
    next.in_fade_end_ms = at - (beat / 2).min(lead / 3);
    next.bass_swap = Some(BassSwap { at_ms: at - beat / 2, len_ms: beat / 2, cut_hz: BASS_CUT_HZ });
    if !word {
        next.out_fade_start_ms = at - 2 * beat / 3;
        next.low_pass = Some(low_pass(at - 2 * beat, (at + beat).min(next.out_fade_end_ms), 6_000.0));
        soften(&mut next);
    }
    let r = next.reverb.as_mut()?;
    r.wet_db = -3.5;
    r.low_cut_hz = 310.0;
    let before = forecast(m, a, b, at)?;
    let mut after = forecast(&next, a, b, at)?;
    if after.peak > before.peak + 0.5 {
        let window = Window { start_ms: at, end_ms: (at + 4 * beat).min(m.duration_ms) };
        next.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db: -2.0 });
        after = forecast(&next, a, b, at)?;
    }
    // The first kick can rise above the surrounding bars. Allow up
    // to half of the step we removed for that accent, never a new dip.
    let accent = ((before.step - after.step) * 0.5).clamp(0.5, 2.0);
    if after.cost() + 0.3 >= before.cost() || after.peak > before.peak + accent || after.dip > before.dip + 0.5 { return None; }
    next.reason += ", building into the drums";
    Some(next)
}

/// A fragment that dies before the pickup sounds like the tail of a
/// different phrase. Keep the two beats that actually set up the hit.
fn detached_pickup(b: &TrackAnalysis, cue: i64, hit: i64, period: i64) -> bool {
    let split = hit - 2 * period;
    if split - cue < STEP || !moves::no_drums(b, cue as f64, split as f64) { return false; }
    let Some(head) = &b.head else { return false };
    let band = head.part(super::ear::BAND);
    let level = |from: i64, to: i64| {
        let span = band.get((from / STEP) as usize..(to / STEP) as usize)?;
        if span.is_empty() { return None; }
        let power = span.iter().map(|&v| super::edge_power(v)).sum::<f64>() / span.len() as f64;
        Some(10.0 * power.log10() - f64::from(b.lufs))
    };
    level(cue, split).zip(level(split, hit)).is_some_and(|(first, last)| first >= -14.0 && last <= -17.0 && first - last >= 5.0)
}

/// A strong last stroke can give way to a ringing tail. Bring up
/// only the last half beat of an approaching riff, after its upbeat,
/// so the two drummers never play a second beat together.
fn into_release(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64, beat: i64) -> Option<TransitionPlan> {
    use super::ear::{BAND, DRUMS};

    let exit = m.out_start_ms + at;
    let hit = m.in_start_ms + at - m.in_delay_ms;
    let lead = (30_000.0 / b.intro_bpm).round() as i64;
    let cue = hit - lead;
    if !(MIN_FADE_MS..=beat.min(at)).contains(&lead) || cue < b.silence_start_ms || 2 * m.duration_ms > room.in_dur - cue
        || !b.intro_beats.iter().any(|x| x.sure && x.downbeat && x.at_ms.abs_diff(hit) <= (STEP / 2) as u64)
        || sings_after(a, (exit - lead) as f64) || super::sings_before(b, hit as f64)
        || a.vocals.last().is_some_and(|v| v.end_ms > exit - lead)
        || b.vocals.iter().any(|v| v.start_ms < hit && v.end_ms > cue)
        || moves::sings_over(a, a.tail.as_ref(), true, (exit - lead / 2) as f64, moves::LEAD_UNDER_DB)?
        || moves::sings_over(b, b.head.as_ref(), false, (hit - lead / 2) as f64, moves::LEAD_UNDER_DB)? { return None; }

    let tail = bridge::Levels::outro(a)?;
    if tail.db(exit - beat, 2)? - tail.db(exit + STEP, 3)? < 6.0 { return None; }
    // Require the band to overtake the drums before the hit. Exclude
    // the block containing the hit itself from the pickup measurement.
    let head = b.head.as_ref()?;
    let band = bridge::Levels::starting(head.part(BAND));
    let drums = bridge::Levels::starting(head.part(DRUMS));
    let last = hit - hit.rem_euclid(STEP) - STEP;
    let riff = band.db(last, 1)?;
    if riff < b.lufs - 10.0 || riff < drums.db(last, 1)? || band.db(hit, 3)? - riff < 2.0
        || band.db(last + STEP, 1)? < drums.db(last + STEP, 1)? { return None; }

    let mut next = m.clone();
    next.in_start_ms = cue;
    next.in_delay_ms = at - lead;
    next.in_fade_start_ms = next.in_delay_ms;
    let before = forecast(m, a, b, at)?;
    let after = forecast(&next, a, b, at)?;
    if after.preview < 0.1 || after.peak > before.peak + 0.5 || after.dip > before.dip + 0.5
        || after.step > before.step + 0.5 { return None; }
    next.reason += ", bringing the riff up under the last stroke";
    Some(next)
}

/// A dry switch can keep the level steady and still bring in an entire
/// treble band at once. Let the recording's own pickup announce the hit.
fn dry_pickup(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, at: i64, beat: i64) -> Option<TransitionPlan> {
    let hp = m.high_pass?;
    if m.kind != TransitionKind::ReverbWash || m.reverb.is_some() || m.bass_swap.is_none() || m.low_pass.is_some()
        || m.opening.is_some() || m.fader_ride.is_some() || m.highs_in.is_some()
        || m.out_fade_start_ms != at || m.in_fade_end_ms != at || m.out_fade_end_ms != m.duration_ms
        || hp.end_ms != m.duration_ms || hp.start_ms != at || at - m.in_delay_ms > DECLICK_MS as i64
        || !(60.0..=210.0).contains(&b.intro_bpm) || !(280..=1_000).contains(&beat) { return None; }
    let exit = m.out_start_ms + at;
    let hit = m.in_start_ms + at - m.in_delay_ms;
    let levels = bridge::hit_levels(a, b, exit, hit)?;
    if levels.ending > -3.0 {
        return into_release(m, a, b, room, at, beat);
    }
    if levels.attack < 2.0 || levels.pickup < -3.0 { return None; }
    let before = forecast(m, a, b, at)?;
    if before.bright < 7.0 { return None; }

    let singing = moves::sings_over(a, a.tail.as_ref(), true, exit as f64, moves::LEAD_UNDER_DB)?;
    let period = (60_000.0 / b.intro_bpm).round() as i64;
    let bar = super::bar_beats(b) * period;
    let span = bar.min(at).min(hit - b.silence_start_ms);
    let detached = !singing && levels.attack - levels.pickup > 4.0 && detached_pickup(b, hit - span, hit, period);
    let lead = if detached { 2 * period } else { span };
    let cue = hit - lead;
    let meet = if singing { exit + beat } else { exit };
    if lead < period || 2 * m.duration_ms > room.in_dur - cue || moves::enters_mid_line(b, cue as f64)
        || moves::drums_on(a, (meet - lead) as f64, meet as f64)
        || (singing || b.vocal_start_ms < hit + bar) && moves::lead_from(b, cue).is_some_and(|t| t < hit - STEP)
        || b.vocals.iter().any(|v| v.start_ms < hit - STEP && v.end_ms > cue) { return None; }

    let mut next = m.clone();
    let mut dip = before.dip;
    if singing {
        // The grid rounds vocal_end_ms back to the start of a recorded
        // fade. A timed last vowel may still be audible in that bar.
        let last = a.vocals.last().filter(|v| v.start_ms < exit).map_or(a.vocal_end_ms, |v| v.end_ms);
        if !(1..=2 * beat).contains(&(last - exit)) || m.duration_ms - at < beat + 2 * period
            || moves::sings_over(a, a.tail.as_ref(), true, (meet + STEP) as f64, moves::LEAD_UNDER_DB)? { return None; }
        // Keep the ending at the same song time. Compare the pickup
        // with the natural breath after the word on this beat too.
        next.out_start_ms += beat;
        next.duration_ms -= beat;
        next.out_fade_end_ms -= beat;
        next.high_pass = Some(Sweep { end_ms: next.out_fade_end_ms, ..hp });
        dip = dip.max(forecast(&next, a, b, at)?.dip);
        let at_ms = at - lead + lead / 3;
        next.highs_in = Some(HighsIn { at_ms, len_ms: at - at_ms, hz: 3_200.0, db: -8.0 });
        let window = Window { start_ms: at, end_ms: (at + 3 * period).min(next.duration_ms) };
        next.fader_ride = Some(FaderRide { window, outgoing: false, approach: None, db: -1.5 });
    } else if sings_after(a, (exit - beat) as f64) { return None; }
    next.in_start_ms = cue;
    next.in_delay_ms = at - lead;
    next.in_fade_start_ms = next.in_delay_ms;
    if detached {
        next.highs_in = Some(HighsIn { at_ms: at - period, len_ms: period, hz: 2_600.0, db: -9.0 });
    }
    // A loud downbeat after a quiet lead needs the reverse of a long
    // fade: expose the pickup and ease off just before the impact.
    if detached || singing && levels.attack - levels.pickup > 4.0 {
        let start_ms = (at - 400).max(next.in_delay_ms);
        let window = Window { start_ms: at + period, end_ms: (at + 5 * period).min(next.duration_ms + period) };
        if window.start_ms >= next.duration_ms { return None; }
        let approach = Some(Window { start_ms, end_ms: at });
        next.fader_ride = Some(FaderRide { window, outgoing: false, approach, db: -2.5 });
    }
    let after = forecast(&next, a, b, at)?;
    if after.bright > before.bright - 3.0 || after.peak > before.peak + 1.0 || after.dip > dip + 1.0
        || after.dip > before.dip + 1.0 && after.cost() > before.cost() { return None; }
    next.reason += ", easing the riff in before the beat";
    Some(next)
}

fn shape_hit(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, at: i64, beat: i64) {
    let exit = m.out_start_ms + at;
    let hit = m.in_start_ms + at - m.in_delay_ms;
    if m.kind != TransitionKind::ReverbWash || m.low_pass.is_some() || m.opening.is_some() || m.fader_ride.is_some()
        || m.reverb.is_some_and(|r| r.freeze_ms != 0 || r.fill_break) || at < MIN_FADE_MS || hit < 1_000
        || moves::sings_over(a, a.tail.as_ref(), true, (exit - beat) as f64, moves::LEAD_UNDER_DB) != Some(false) {
        return;
    }
    let Some(bridge::HitLevels { ending, pickup, attack: rise }) = bridge::hit_levels(a, b, exit, hit) else { return };
    let bare = at - m.in_delay_ms <= DECLICK_MS as i64;
    // A dry cut is a good move on a strong last beat. Keep it
    // unless the departing track has already faded away and
    // there's enough sound before the new hit to bridge the gap.
    let dry = m.reverb.is_none();
    if bare && !dry && s.bass_swap {
        if let Some(build) = into_pulse(m, a, b, at, beat) {
            *m = if s.beat_match && !sings_after(a, (exit - 2 * beat) as f64) {
                after_roll(&build, a, b, room, at, beat).unwrap_or(build)
            } else {
                build
            };
            return;
        }
    }
    if sings_after(a, (exit - beat - STEP / 2) as f64) { return; }
    if dry && (!bare || ending > -5.0 || rise < 4.0 || pickup < -6.0 || super::sings_before(b, hit as f64)) { return; }
    if rise < -5.0 || !bare && rise < -3.0 { return; }
    let Some(original) = forecast(m, a, b, at) else { return };
    let mut next = m.clone();
    if bare {
        // Cue the sound leading into the attack. At two different
        // tempos a pickup with drums has to be short. Move delay and
        // start together, never the incoming or outgoing downbeat.
        let bar = (super::bar_beats(a) * beat).min(at).min(hit - b.silence_start_ms);
        let drums = !moves::no_drums(b, (hit - bar) as f64, hit as f64);
        let lead = if drums { bar.min(2 * beat) } else { bar };
        if lead < MIN_FADE_MS || moves::enters_mid_line(b, (hit - lead) as f64)
            || moves::lead_from(b, hit - lead).is_some_and(|ms| ms < hit - STEP
                && moves::sings_over(a, a.tail.as_ref(), true, (exit - (hit - ms)) as f64, moves::LEAD_UNDER_DB + 3.0) == Some(true))
            || dry && (drums && moves::drums_on(a, (exit - lead) as f64, exit as f64)
                || moves::lead_from(b, hit - lead).is_some_and(|ms| ms < hit))
            || 2 * m.duration_ms > room.in_dur - (hit - lead) {
            return;
        }
        next.in_start_ms = hit - lead;
        next.in_delay_ms = at - lead;
        next.in_fade_start_ms = next.in_delay_ms;
        next.in_fade_end_ms = at;
        if s.bass_swap {
            let len_ms = (beat / 4).min(lead);
            next.bass_swap = Some(BassSwap { at_ms: at - len_ms, len_ms, cut_hz: BASS_CUT_HZ });
        }
    }
    // Keep the dry attack and make the room behind it less prominent.
    if let Some(r) = &mut next.reverb {
        r.wet_db = -3.5;
        r.decay_s = 11.0;
        r.low_cut_hz = 290.0;
    }
    let mut best = original.cost() - 0.3;
    let mut choose = |candidate: &TransitionPlan| {
        let Some(score) = forecast(candidate, a, b, at) else { return };
        // A little of the figure before the hit can prepare the ear
        // for a change of timbre. Count it only if it comes through
        // before the final stroke and doesn't leave a bigger step.
        let prepares = bare && !dry && candidate.in_fade_end_ms < at && score.step <= original.step + 0.5;
        let cost = score.cost() - if prepares { 2.0 * score.preview.min(0.5) } else { 0.0 };
        if score.dip > original.dip + 0.5 || score.peak > original.peak + 0.5 || cost >= best { return; }
        best = cost;
        m.clone_from(candidate);
    };
    choose(&next);
    if bare && !dry && pickup >= -6.0 && at - next.in_delay_ms >= 2 * beat && at < next.duration_ms {
        // Put the figure in front just before its beat, keeping the
        // low end on the old clock until the final stroke.
        let mut open = next.clone();
        open.in_fade_end_ms = at - 2 * beat / 3;
        if let Some(swap) = &mut open.bass_swap {
            swap.len_ms = 3 * beat / 4;
            swap.at_ms = at - swap.len_ms;
        }
        open.out_fade_start_ms = at - 3 * beat / 4;
        open.low_pass = Some(low_pass(at - 2 * beat, (at + beat).min(open.out_fade_end_ms), 4_000.0));
        soften(&mut open);
        if rise <= 3.0 { choose(&open); }
        if rise >= -1.0 {
            let window = Window { start_ms: at, end_ms: (at + 4 * beat).min(open.duration_ms) };
            let db = -rise.clamp(1.5, 4.0);
            open.fader_ride = Some(FaderRide { outgoing: false, approach: None, window, db });
            choose(&open);
        }
    }
    // When the band comes in several dB above the outgoing phrase,
    // ease the first attack down, then let its own dynamics return.
    if rise > 0.0 {
        let start_ms = (at - beat).max(next.in_delay_ms);
        if start_ms < at && at < next.duration_ms {
            let approach = Some(Window { start_ms, end_ms: at });
            let window = Window { start_ms: at, end_ms: (at + 4 * beat).min(next.duration_ms) };
            if rise >= 3.0 {
                next.fader_ride = Some(FaderRide { outgoing: false, approach, window, db: -(rise / 3.0).min(2.0) });
                choose(&next);
            }
            next.fader_ride = Some(FaderRide { outgoing: false, approach, window, db: -rise.clamp(1.0, 4.0) });
            choose(&next);
        }
    }
    // Let the last beat lose its brightness before the drummer
    // changes, but don't leave a gap before a very quiet pickup.
    next.low_pass = Some(low_pass((at - 3 * beat).max(0), (at + beat).min(next.out_fade_end_ms), 2_500.0));
    soften(&mut next);
    choose(&next);
    // Only a pickup with real weight can take over this early.
    if pickup > -6.0 {
        next.out_fade_start_ms = (at - 3 * beat / 2).max(0);
        choose(&next);
    }
    if bare && m.in_fade_end_ms - m.in_delay_ms >= MIN_FADE_MS {
        m.reason += ", bringing in the pickup";
    }
}

const STEP: i64 = Edge::LEVEL_MS;

/// A drummer or a singer can leave space between each of the first
/// few notes. If the last chord is already dying away, let a single
/// diffuse reflection span those rests. Following each gap separately
/// makes the room pump in time with the beat.
fn over_rests(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) -> Option<Reverb> {
    let at = m.out_fade_start_ms;
    let beat = (super::bar_ms(b) / super::bar_beats(b) as f64).round() as i64;
    if !(300..=900).contains(&beat) || at < 2 * beat || m.in_start_ms > b.silence_start_ms + MIN_FADE_MS
        || m.in_fade_end_ms > at + beat || m.in_delay_ms < at - 2 * beat
        || m.fader_ride.is_some() || m.opening.is_some() || m.reverb.is_some() || m.echo.is_some()
        || sings_after(a, (m.out_start_ms + at) as f64) || a.lufs <= -60.0 || b.lufs <= -60.0 {
        return None;
    }
    let (tail, head) = (bridge::Levels::outro(a)?, bridge::Levels::intro(b)?);
    let old = |t| tail.power(m.out_start_ms + t);
    let full = |db: f32| 10f64.powf(f64::from(db) / 10.0);
    let (left, right) = (full(a.lufs), full(b.lufs));
    if old(at)? > 0.1 * left || old(at - 4 * STEP)? < 0.1 * left { return None; }
    let mut heard = false;
    let mut rests = 0;
    for i in 0..5 * beat / STEP {
        let t = i * STEP + STEP / 2;
        let new = head.power(m.in_start_ms + t)? / right;
        if new > 0.2 { heard = true; }
        if heard && new < 0.03 && old(m.in_delay_ms + t)? < left * 0.05 {
            heard = false;
            rests += 1;
        }
        if rests >= 2 && heard { break; }
    }
    if rests < 2 || !heard { return None; }
    // Let the last word go. Hold just the instrumental release
    // and leave more space for a singer than for a drum entrance.
    let start = (at - 2 * beat).max(a.vocal_end_ms - m.out_start_ms).max(0);
    if start + STEP > at { return None; }
    let vocal = super::sings_before(b, (m.in_start_ms + 2 * beat) as f64)
        || moves::lead_from(b, m.in_start_ms).is_some_and(|t| t < m.in_start_ms + 2 * beat);
    let r = Reverb {
        send: Window { start_ms: start, end_ms: at },
        freeze_ms: (3 * beat / 2).min(1_900), decay_s: 6.0, wet_db: if vocal { -12.0 } else { -8.0 }, low_cut_hz: 300.0,
        fill_break: false, phrase_db: None, landing_db: None,
    };
    let end = moves::ring_end(r);
    (end <= room.max_len && 2 * (end - m.in_delay_ms) <= room.in_dur - m.in_start_ms).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{blank, forecast::{monitor, swells}};
    use crate::types::{FadeCurve, MixStyle};

    fn edge(db: u8) -> Edge {
        let n = Edge::LEVELS;
        Edge {
            levels: vec![db; n], bass_percent: vec![10; n], mids: vec![db + 2; n], highs: vec![db + 20; n],
            parts: vec![160; 4 * n], ..Default::default()
        }
    }

    fn pair() -> (TrackAnalysis, TrackAnalysis, Room, AutoMixSettings) {
        let a = TrackAnalysis { duration_ms: 60_000, bpm: 120.0, lufs: -14.0, tail: Some(edge(30)), ..Default::default() };
        let b = TrackAnalysis { duration_ms: 60_000, bpm: 90.0, lufs: -14.0, head: Some(edge(30)), ..Default::default() };
        let s = AutoMixSettings { style: MixStyle::Dj, bass_swap: true, max_transition_s: 16.0, ..Default::default() };
        let room = Room::new(Some(&a), Some(&b), 0, 0, &s);
        (a, b, room, s)
    }

    fn wash(hit: i64) -> TransitionPlan {
        let delay = if hit == 0 { 2_000 } else { 1_980 };
        let mut p = blank(TransitionKind::ReverbWash, 50_000, (hit - 20).max(0), 8_000, String::new());
        p.fade_curve = FadeCurve::SineSquared;
        p.in_delay_ms = delay;
        p.in_fade_start_ms = delay;
        p.in_fade_end_ms = if hit == 0 { 2_004 } else { 2_000 };
        p.out_fade_start_ms = 1_750;
        p.out_fade_end_ms = 2_125;
        p.reverb = Some(Reverb {
            send: Window { start_ms: 0, end_ms: 2_125 }, freeze_ms: 0, decay_s: 9.0, wet_db: 0.0, low_cut_hz: 250.0,
            fill_break: false, phrase_db: None, landing_db: None,
        });
        p
    }

    #[test]
    fn a_sustained_riff_has_time_to_rise_over_a_held_chord() {
        let (a, mut b, _, _) = pair();
        let mut m = wash(20);
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 6_000;
        m.reverb = None;
        let mut mix = m.clone();
        ease_riff(&mut mix, &a, &b);
        assert_eq!((mix.in_delay_ms, mix.in_start_ms), (m.in_delay_ms, m.in_start_ms));
        assert_eq!(mix.in_fade_end_ms, 3_000);
        let gains = crate::automix::mixer::deck_gains(&mix);
        assert!((0.4..0.8).contains(&gains(2_100.).1));
        assert!(gains(3_000.).1 >= 0.99);

        // The mixer lets the new bass rise with this fader. The forecast
        // must not count it at full level as soon as the old bass leaves.
        let mut swap = mix.clone();
        swap.out_gain_db = -24.0;
        swap.bass_swap = Some(BassSwap { at_ms: 1_500, len_ms: 500, cut_hz: BASS_CUT_HZ });
        let mut low = b.clone();
        let head = low.head.as_mut().unwrap();
        head.bass_percent.fill(100);
        head.mids.fill(200);
        head.highs.fill(200);
        let level = |at| monitor::<1>(&swap, &a, &low, at, None, 1.0).unwrap()[0][0];
        assert!(level(2_100) < 0.6 * level(6_100));

        // A single stroke needs its attack, even in a long transition.
        b.head.as_mut().unwrap().levels[1..].fill(120);
        let mut stroke = m.clone();
        ease_riff(&mut stroke, &a, &b);
        assert_eq!(stroke, m);
    }

    #[test]
    fn two_bands_share_the_last_beat_but_leave_the_last_word_alone() {
        let (mut a, mut b, _, _) = pair();
        a.stop_ms = 52_000;
        let m = wash(20);
        let mut mix = m.clone();
        ease_riff(&mut mix, &a, &b);
        assert_eq!(mix.out_start_ms + mix.in_fade_end_ms, a.stop_ms);
        assert_eq!(mix.in_delay_ms, m.in_delay_ms - 500);
        let (out, inc) = crate::automix::mixer::deck_gains(&mix)(1_750.);
        assert!(out > 0.5 && inc > 0.5);
        for (last, first) in [(51_800, 4_000), (49_000, 300)] {
            a.vocal_end_ms = last;
            b.vocal_start_ms = first;
            b.vocal_end_ms = 39_000;
            let mut voice = m.clone();
            ease_riff(&mut voice, &a, &b);
            assert_eq!(voice, m);
        }
    }

    #[test]
    fn a_quiet_guitar_answers_the_recorded_stop_without_skipping_its_pickup() {
        let (mut a, mut b, room, _) = pair();
        let mut m = wash(0);
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 3_000;
        m.in_delay_ms = 2_500;
        m.in_fade_start_ms = 2_500;
        m.in_fade_end_ms = 6_000;
        let r = m.reverb.as_mut().unwrap();
        r.send = Window { start_ms: 1_000, end_ms: 3_000 };
        r.wet_db = -9.0;
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, db: 4.0, window: Window { start_ms: 5_000, end_ms: 13_500 },
        });
        a.stop_ms = 55_800;
        let tail = a.tail.as_mut().unwrap();
        tail.levels[279..].fill(72);
        // The last chant isn't in the lyrics. Leave it on the record.
        let voice = 3 * Edge::LEVELS;
        tail.parts[voice + 270..voice + 279].fill(44);
        b.intro_beats.push(crate::types::Beat { at_ms: 2_296, sure: true, downbeat: true });
        let head = b.head.as_mut().unwrap();
        head.levels.fill(72);
        head.levels[11..16].fill(36);
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, room| super::super::wash::finish(&m, a, b, room);
        let next = mix(&a, &b, room).expect("a full last phrase and a measured answer");
        let at = a.stop_ms - next.out_start_ms;
        assert_eq!(next.out_fade_start_ms, at);
        assert!(next.out_fade_end_ms > at);
        assert_eq!(next.in_start_ms, 0);
        assert_eq!(at - next.in_delay_ms, 2_296);
        assert!(next.in_fade_end_ms < at);
        assert_eq!(next.reverb.unwrap().send.end_ms, at);
        assert!(next.fader_ride.unwrap().window.end_ms - next.in_delay_ms <= 11_000);

        // A short window, two singers, an unsupported accent, or an
        // unconfirmed stop can't justify moving the original exit.
        assert!(mix(&a, &b, Room { max_len: 7_000, ..room }).is_none());
        b.head.as_mut().unwrap().parts[voice + 3..voice + 8].fill(32);
        assert!(mix(&a, &b, room).is_none());
        b.head.as_mut().unwrap().parts.fill(160);
        b.head.as_mut().unwrap().levels.fill(72);
        assert!(mix(&a, &b, room).is_none());
        b.head.as_mut().unwrap().levels[11..16].fill(36);
        a.tail.as_mut().unwrap().levels.fill(30);
        assert!(mix(&a, &b, room).is_none());
    }

    #[test]
    fn the_first_breath_of_a_quiet_verse_can_land_over_the_last_unsung_beat() {
        let (mut a, mut b, room, _) = pair();
        let mut m = wash(0);
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 3_000;
        m.in_delay_ms = 2_500;
        m.in_fade_start_ms = 2_500;
        m.in_fade_end_ms = 3_060;
        m.reverb.as_mut().unwrap().send = Window { start_ms: 1_000, end_ms: 3_000 };
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, db: 2.0, window: Window { start_ms: 5_000, end_ms: 14_500 },
        });
        let voice = 3 * Edge::LEVELS;
        a.tail.as_mut().unwrap().parts[258..265].fill(36);
        b.vocal_start_ms = 560;
        b.vocal_end_ms = 44_000;
        let head = b.head.as_mut().unwrap();
        head.levels[..3].fill(70);
        head.levels[3..66].fill(44);
        head.parts[voice + 3..voice + 12].fill(46);
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| super::super::wash::finish(&m, a, b, room);
        let next = mix(&a, &b).expect("a breath over the last beat");
        assert_eq!(next.in_delay_ms + b.vocal_start_ms, 2_500);
        assert_eq!(next.in_fade_end_ms, 2_500);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);
        assert_eq!(next.reverb, m.reverb);
        let ride = next.fader_ride.unwrap();
        assert!(ride.db > 2.0 && ride.db <= 3.5);
        assert_eq!(ride.window.end_ms - next.in_delay_ms, 12_000);

        // A drum ending continues beyond the planned bar. Let it
        // resolve, with the singer coming up just before the stop.
        let mut band = a.clone();
        band.stop_ms = 55_800;
        let edge = band.tail.as_mut().unwrap();
        edge.levels[279..].fill(72);
        edge.parts[265..279].fill(36);
        let release = mix(&band, &b).unwrap();
        assert_eq!(release.out_start_ms + release.out_fade_end_ms, band.stop_ms);
        assert_eq!(release.out_start_ms + release.in_delay_ms + b.vocal_start_ms, band.stop_ms - 200);
        assert_eq!(release.reverb.unwrap().freeze_ms, 667);
        assert_eq!(release.fader_ride.unwrap().window.end_ms - release.in_delay_ms, 12_000);
        // No move to an unconfirmed stop or across another singer.
        band.tail.as_mut().unwrap().parts[voice + 272..voice + 278].fill(30);
        assert_eq!(mix(&band, &b).unwrap().out_start_ms, m.out_start_ms);
        band.tail.as_mut().unwrap().parts[voice + 272..voice + 278].fill(160);
        band.tail.as_mut().unwrap().levels.fill(30);
        assert_eq!(mix(&band, &b).unwrap().out_start_ms, m.out_start_ms);

        // The band comes back while the lift would still be audible.
        b.head.as_mut().unwrap().levels[36..66].fill(30);
        assert_eq!(mix(&a, &b).unwrap().fader_ride.unwrap().db, 2.0);

        // A trailing voice, a quiet old song or an already clear
        // new voice needs the original timing.
        a.tail.as_mut().unwrap().parts[voice + 259..voice + 265].fill(34);
        assert!(mix(&a, &b).is_none());
        a.tail.as_mut().unwrap().parts[voice + 259..voice + 265].fill(160);
        a.tail.as_mut().unwrap().levels.fill(68);
        assert!(mix(&a, &b).is_none());
        a.tail.as_mut().unwrap().levels.fill(30);
        b.head.as_mut().unwrap().levels[..3].fill(32);
        assert!(mix(&a, &b).is_none());
    }

    #[test]
    fn a_wash_keeps_the_last_word_and_leaves_the_next_voice_alone() {
        let (mut a, mut b, room, _) = pair();
        let mut m = wash(0);
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 3_000;
        m.reverb.as_mut().unwrap().send = Window { start_ms: 1_000, end_ms: 3_000 };
        m.fader_ride = Some(FaderRide {
            outgoing: false, approach: None, db: 3.0, window: Window { start_ms: 5_000, end_ms: 15_000 },
        });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, room| super::super::wash::finish(&m, a, b, room);
        // A long last note on the recording outlives its lyric.
        a.vocal_end_ms = 51_000;
        let voice = 3 * Edge::LEVELS;
        a.tail.as_mut().unwrap().parts[voice + 262..voice + 269].fill(40);
        let head = b.head.as_mut().unwrap();
        head.levels[..42].fill(55);
        let next = mix(&a, &b, room).unwrap();
        assert_eq!(next.out_start_ms, m.out_start_ms);
        assert_eq!(next.out_fade_start_ms, 3_900);
        assert_eq!(next.reverb.unwrap().send.end_ms, next.out_fade_start_ms);
        assert_eq!(next.reverb.unwrap().freeze_ms, 0);
        assert!(next.out_eq.unwrap().mid.is_none());
        assert!(next.in_fade_end_ms > next.in_delay_ms && next.in_delay_ms < next.out_fade_start_ms);
        assert_eq!(next.fader_ride.unwrap().window.end_ms - next.in_delay_ms, 13_000);
        b.head.as_mut().unwrap().levels[..42].fill(80);
        let sparse = mix(&a, &b, room).unwrap();
        assert!(sparse.reverb.unwrap().freeze_ms > 0);
        assert!(sparse.duration_ms >= moves::ring_end(sparse.reverb.unwrap()));
        assert!(mix(&a, &b, Room { max_len: 8_000, ..room }).is_none());
        b.head.as_mut().unwrap().parts[voice + 15..voice + 19].fill(30);
        assert!(mix(&a, &b, room).is_none());
        b.head.as_mut().unwrap().parts.fill(160);
        a.tail.as_mut().unwrap().parts[voice + 290..voice + 295].fill(30);
        assert!(mix(&a, &b, room).is_none(), "another line still to come");
        a.tail.as_mut().unwrap().parts.fill(160);
        a.tail.as_mut().unwrap().parts[voice + 265] = 30;
        assert!(mix(&a, &b, room).is_none(), "a single loud block is not a singer");
    }

    #[test]
    fn let_the_riff_finish_and_leave_space_for_a_quiet_pickup_before_the_voice() {
        let (mut a, mut b, room, s) = pair();
        a.silence_end_ms = 57_000;
        a.stop_ms = 56_000;
        let tail = a.tail.as_mut().unwrap();
        tail.levels[..280].fill(24);
        tail.parts[..280].fill(32);
        tail.levels[280..].fill(120);
        tail.mids[280..].fill(120);
        tail.highs[280..].fill(120);

        b.bpm = 100.0;
        b.vocal_start_ms = 2_800;
        b.vocal_end_ms = 50_000;
        let head = b.head.as_mut().unwrap();
        head.levels[..10].fill(96);
        head.levels[10..100].fill(48);
        head.mids[..10].fill(100);
        head.mids[10..100].fill(52);
        head.highs[..100].fill(72);
        let band = super::super::ear::BAND * Edge::LEVELS;
        let voice = super::super::ear::VOICE * Edge::LEVELS;
        head.parts[band + 10..band + 14].fill(48);
        head.parts[voice + 14..voice + 25].fill(50);

        let mut m = wash(20);
        m.in_start_ms = 400;
        m.in_delay_ms = 0;
        m.in_fade_start_ms = 0;
        m.in_fade_end_ms = 1_600;
        m.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        let mix = |m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room| {
            let mut next = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut next, a, b, room, &s);
            next
        };
        let next = mix(&m, &a, &b, room);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        let at = a.stop_ms - next.out_start_ms;
        assert_eq!(next.in_delay_ms + 1_600, at + 300);
        assert!(next.out_fade_end_ms >= at && next.out_fade_end_ms < next.in_delay_ms + 2_400);
        assert!(next.in_fade_end_ms <= next.in_delay_ms + 1_600);
        assert_eq!(next.reverb.unwrap().send.end_ms, at);
        assert!(next.fader_ride.unwrap().db > 4.0);
        let short = Room { max_len: 3_000, ..room };
        assert_eq!(mix(&m, &a, &b, short), m);
        let mut dry = m.clone();
        dry.reverb = None;
        dry.out_fade_start_ms = 2_000;
        dry.out_fade_end_ms = 6_000;
        assert_eq!(mix(&dry, &a, &b, room).in_delay_ms, next.in_delay_ms);
        // A held tone or a noise ending can dissolve over a longer
        // phrase, while a final word or drum hit needs an audible edge.
        let mut tone = a.clone();
        let data = tone.tail.as_mut().unwrap();
        data.levels[..280].fill(32);
        data.mids[..280].fill(36);
        data.highs[..280].fill(54);
        data.parts.fill(130);
        data.parts[band..band + 280].fill(36);
        let long = mix(&m, &tone, &b, room);
        assert!(long.out_start_ms < next.out_start_ms);
        assert_eq!(long.out_start_ms + long.out_fade_end_ms, a.stop_ms);
        assert_eq!(long.in_delay_ms + 1_600, long.out_fade_end_ms);
        assert!(long.reverb.unwrap().send.end_ms < long.out_fade_end_ms);
        assert!(long.low_pass.unwrap().to_hz < next.low_pass.unwrap().to_hz);
        tone.vocal_end_ms = 55_500;
        assert_eq!(mix(&m, &tone, &b, room).out_start_ms, next.out_start_ms);
        tone.vocal_end_ms = 0;
        tone.tail.as_mut().unwrap().parts[voice + 275..voice + 280].fill(26);
        assert_eq!(mix(&m, &tone, &b, room).out_start_ms, next.out_start_ms);

        let mut drums = a.clone();
        drums.outro_stability = 0.9;
        let beat = mix(&m, &drums, &b, room);
        assert!(beat.out_fade_start_ms < next.out_fade_start_ms);
        assert_eq!(beat.in_delay_ms, next.in_delay_ms);
        assert!(beat.reverb.unwrap().send.end_ms < at);
        // A whole beat early at half time would leave the next
        // guitar waiting more than two of its beats for an answer.
        let mut faster = b.clone();
        faster.bpm = 150.0;
        let mut slow = m.clone();
        Entrance::Start { at: 3_000, beat: 750 }.shape(&mut slow, &drums, &faster, room, &s);
        assert_eq!(slow.out_start_ms + slow.reverb.unwrap().send.end_ms, drums.stop_ms);
        assert_eq!(slow.out_fade_end_ms - slow.out_fade_start_ms, 750);
        drums.tail.as_mut().unwrap().parts.clear();
        assert_eq!(mix(&m, &drums, &b, room), next);

        // A breakdown followed by a long coda can leave more music
        // than the skip limit. Play through it to a measured ending.
        let mut early = m.clone();
        early.out_start_ms = 31_000;
        a.exit_ms = 37_000;
        assert_eq!(mix(&early, &a, &b, room).out_start_ms, next.out_start_ms);
        a.gap_ms = 40_000;
        a.gap_end_ms = 50_000;
        assert_eq!(mix(&early, &a, &b, room), early, "a hidden track is a different phrase");
        a.gap_ms = 0;
        a.gap_end_ms = 0;
        a.exit_ms = 0;
        a.vocal_end_ms = 58_000;
        assert_eq!(mix(&m, &a, &b, room), m);
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[14..20].fill(20);
        assert_eq!(mix(&m, &a, &b, room), m);
    }

    #[test]
    fn a_quiet_line_can_answer_a_later_riff_without_moving_off_the_grid() {
        let (mut a, mut b, room, _) = pair();
        a.outro_bpm = 120.0;
        a.outro_stability = 0.9;
        a.silence_end_ms = 57_000;
        a.exit_ms = 47_500;
        a.vocal_end_ms = 29_000;
        let tail = a.tail.as_mut().unwrap();
        tail.levels[..238].fill(26);
        tail.levels[238..260].fill(44);
        tail.levels[260..].fill(84);

        b.intro_bpm = 117.6;
        b.vocal_start_ms = 2_800;
        b.vocal_end_ms = 45_000;
        let head = b.head.as_mut().unwrap();
        head.levels[..10].fill(96);
        head.levels[10..100].fill(48);
        let band = super::super::ear::BAND * Edge::LEVELS;
        let voice = super::super::ear::VOICE * Edge::LEVELS;
        head.parts[band + 10..band + 14].fill(48);
        head.parts[voice + 14..voice + 25].fill(50);

        let mut m = blank(TransitionKind::BeatMatched, 31_000, 400, 6_400, String::new());
        m.tempo_ratio = 1.0 / 0.98;
        m.bend = Some(crate::types::Bend { start_ms: 0, end_ms: 6_400 });
        m.out_fade_start_ms = 4_800;
        m.in_fade_end_ms = 1_600;
        m.bass_swap = Some(BassSwap { at_ms: 3_200, len_ms: 1_600, cut_hz: 180.0 });
        m.fader_ride = Some(FaderRide {
            db: 4.0, window: Window { start_ms: 4_800, end_ms: 20_000 }, outgoing: false, approach: None,
        });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| super::super::quiet::through_build(&m, a, b, room);
        let next = mix(&a, &b).expect("a full riff is left before the recorded fade");
        let word = next.wall_of_in_song((b.vocal_start_ms - next.in_start_ms) as f64);
        let last = next.out_start_ms + next.out_heard_ms(word).round() as i64;
        assert_eq!((next.out_start_ms - m.out_start_ms) % 2_000, 0);
        assert!(last.abs_diff(a.exit_ms) < 500);
        assert_eq!((next.in_start_ms, next.bend), (m.in_start_ms, m.bend));
        assert!(next.out_eq.unwrap().mid.unwrap().window.end_ms <= word.ceil() as i64);
        assert!(next.fader_ride.unwrap().db > 4.0);
        a.vocal_end_ms = 46_000;
        assert!(mix(&a, &b).is_none());
        a.vocal_end_ms = 29_000;
        a.tail.as_mut().unwrap().levels.fill(26);
        assert!(mix(&a, &b).is_none(), "a full band is still going");
        a.tail.as_mut().unwrap().levels[238..].fill(44);
        b.head.as_mut().unwrap().parts[super::super::ear::DRUMS * Edge::LEVELS..][..20].fill(38);
        assert!(mix(&a, &b).is_none());
    }

    #[test]
    fn play_a_drum_pickup_into_the_exit_without_covering_a_final_word() {
        let (mut a, mut b, room, s) = pair();
        let last = a.tail.as_mut().unwrap();
        last.levels[254..260].fill(28);
        last.parts[254..260].fill(36);
        b.bpm = 120.0;
        b.intro_beats = vec![
            crate::types::Beat { at_ms: 100, downbeat: false, sure: true },
            crate::types::Beat { at_ms: 600, downbeat: false, sure: true },
            crate::types::Beat { at_ms: 1_100, downbeat: true, sure: true },
        ];
        let band = super::super::ear::BAND * Edge::LEVELS;
        let head = b.head.as_mut().unwrap();
        head.parts[..6].fill(32);
        head.parts[band + 6..band + 20].fill(36);
        let mut m = wash(20);
        m.reverb = None;
        m.out_fade_start_ms = 2_000;
        m.out_fade_end_ms = 6_000;
        m.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut next = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut next, a, b, room, &s);
            next
        };
        let next = mix(&a, &b);
        assert_eq!(next.in_start_ms, 0);
        assert_eq!(next.in_delay_ms, 900);
        assert_eq!(next.in_fade_end_ms, 1_500);
        let swap = next.bass_swap.unwrap();
        assert_eq!(swap.at_ms, next.in_delay_ms);
        assert_eq!(swap.at_ms + swap.len_ms, m.out_fade_start_ms);
        assert_eq!(next.out_fade_end_ms, m.out_fade_end_ms);

        a.vocal_end_ms = 51_750;
        assert_eq!(mix(&a, &b), m);
        a.vocal_end_ms = 0;
        // A two-beat count on top of a sustained chord sounds like a
        // second ending. Keep the attack on the cut if the drums quit.
        a.tail.as_mut().unwrap().parts[258..260].fill(120);
        assert_eq!(mix(&a, &b), m);
        a.tail.as_mut().unwrap().parts[258..260].fill(36);
        a.tail.as_mut().unwrap().levels.fill(38);
        assert_eq!(mix(&a, &b), m);
        a.tail.as_mut().unwrap().levels.fill(28);
        b.intro_beats[2].sure = false;
        assert_eq!(mix(&a, &b), m);
        b.intro_beats[2].sure = true;
        b.head.as_mut().unwrap().parts[band..band + 6].fill(36);
        assert_eq!(mix(&a, &b), m);

        // With only one incoming drum hit, let it fill a space. Leave
        // a louder outgoing beat or an offbeat fill alone.
        b.intro_beats.remove(1);
        b.intro_beats[1].at_ms = 600;
        b.head.as_mut().unwrap().parts[band..band + 3].fill(160);
        a.tail.as_mut().unwrap().levels.fill(32);
        assert_eq!(mix(&a, &b), m);
        a.tail.as_mut().unwrap().levels[260..264].fill(50);
        assert_eq!(mix(&a, &b).in_delay_ms, 1_400);
        a.tail.as_mut().unwrap().levels[257..260].fill(24);
        assert_eq!(mix(&a, &b), m);
        a.tail.as_mut().unwrap().levels[257..260].fill(32);
        a.outro_beats.push(crate::types::Beat { at_ms: 51_750, sure: true, downbeat: false });
        assert_eq!(mix(&a, &b), m);
    }

    #[test]
    fn soften_a_sustained_band_entrance_but_keep_a_single_downbeat() {
        let (mut a, mut b, room, s) = pair();
        a.tail = Some(edge(52));
        b.head = Some(edge(26));
        let hand = 2_000;
        let mut m = wash(20);
        m.reverb = None;
        m.out_fade_start_ms = hand;
        m.out_fade_end_ms = 6_000;
        m.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: 180.0 });
        let mix = |b: &TrackAnalysis| {
            let mut next = m.clone();
            Entrance::Start { at: hand, beat: 500 }.shape(&mut next, &a, b, room, &s);
            next
        };

        let next = mix(&b);
        assert_eq!(next.in_start_ms, m.in_start_ms);
        assert_eq!(next.in_delay_ms, m.in_delay_ms);
        assert_eq!(next.bass_swap, m.bass_swap);
        assert_eq!(next.in_fade_end_ms, hand, "keep the recorded attack on beat one");
        assert!(next.highs_in.is_none());
        let ride = next.fader_ride.unwrap();
        assert!((-4.0..=-1.5).contains(&ride.db));
        assert_eq!(ride.window.start_ms, hand);
        assert!(ride.window.end_ms - hand >= (-ride.db * 1_400.0) as i64);
        assert!(ride.window.end_ms <= m.duration_ms + crate::automix::mixer::SOLO_RELEASE_MS);
        let gain = crate::automix::mixer::deck_gains(&next);
        assert!(gain((hand + 400) as f64).1 < 0.8);
        assert_eq!(gain(ride.window.end_ms as f64).1, 1.0);

        // A kick by itself doesn't require an entire phrase to be lowered.
        let mut kick = edge(54);
        kick.levels[0] = 18;
        kick.mids[0] = 18;
        kick.highs[0] = 34;
        b.head = Some(kick);
        assert_eq!(mix(&b), m);
        let mut bass = edge(26);
        bass.bass_percent.fill(96);
        bass.mids.fill(62);
        bass.highs.fill(74);
        b.head = Some(bass);
        assert_eq!(mix(&b), m);
        b.head.as_mut().unwrap().highs.clear();
        assert_eq!(mix(&b), m);
    }

    #[test]
    fn a_pickup_smooths_a_bare_hit_without_retiming_either_deck() {
        let (mut a, mut b, room, mut s) = pair();
        let p = wash(6_000);
        let head = b.head.as_mut().unwrap();
        head.levels[30..].fill(16);
        head.mids[30..].fill(18);
        head.highs[30..].fill(36);
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis, s: &AutoMixSettings| {
            let mut m = p.clone();
            Entrance::Hit { at: 2_000, beat: 500 }.shape(&mut m, a, b, room, s);
            m
        };
        let m = mix(&a, &b, &s);
        assert!(m.in_delay_ms + 1_000 <= m.in_fade_end_ms, "{m:?}");
        assert_eq!(m.in_start_ms + m.in_fade_end_ms - m.in_delay_ms, 6_000);
        assert_eq!(m.out_start_ms + m.in_fade_end_ms, 52_000);
        let swap = m.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, 2_000);
        let before = forecast(&p, &a, &b, 2_000).unwrap();
        let after = forecast(&m, &a, &b, 2_000).unwrap();
        assert!(after.cost() < before.cost());
        assert_eq!(before.preview, 0.0);
        assert!(after.preview > 0.25);
        // The pickup may not cut in on a line that only the lyrics or bars know of.
        let sung = |start_ms, end_ms| TrackAnalysis {
            vocal_start_ms: 1_000, vocal_end_ms: 57_000, vocals: vec![crate::types::VocalSpan { start_ms, end_ms }],
            head: b.head.clone().map(|head| Edge { parts: vec![], ..head }), ..b.clone()
        };
        assert_eq!(mix(&a, &sung(1_000, 6_000), &s), p);
        assert_ne!(mix(&a, &sung(1_000, 3_000), &s), p);
        let bars = (0..30).map(|i| crate::types::BarProfile { start_ms: i * 2_000, voice: 1.0, pulse: 1.0, ..Default::default() }).collect();
        assert_eq!(mix(&a, &TrackAnalysis { vocals: vec![], intro_bars: bars, ..sung(0, 0) }, &s), p);
        let mut silent = b.clone();
        silent.head = Some(edge(120));
        assert!(forecast(&m, &a, &silent, 2_000).unwrap().preview < 0.01, "the fader alone cannot prepare an attack");
        s.bass_swap = false;
        assert!(mix(&a, &b, &s).bass_swap.is_none());
        a.vocal_end_ms = 51_500;
        assert_eq!(mix(&a, &b, &s), p);
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().mids.clear();
        assert_eq!(mix(&a, &b, &s), p, "missing analysis isn't a silent intro");
    }

    #[test]
    fn a_stop_meets_the_first_note_beyond_a_quiet_pickup() {
        let (mut a, mut b, room, s) = pair();
        a.stop_ms = 59_500;
        a.vocal_end_ms = 58_500;
        let mut head = edge(30);
        head.levels[..8].fill(86);
        head.mids[..8].fill(88);
        head.highs[..8].fill(110);
        b.head = Some(head);
        b.vocal_start_ms = 7_000;
        b.vocal_end_ms = 40_000;
        let mut p = blank(TransitionKind::MixRampFade, a.stop_ms, 0, 500, String::new());
        p.in_fade_end_ms = MIN_FADE_MS;
        let play = |b: &TrackAnalysis, room, s: &AutoMixSettings| {
            let mut m = p.clone();
            at_stop(&mut m, &a, b, room, s);
            m
        };
        let q = play(&b, room, &s);
        assert_eq!(q.in_start_ms, 0);
        assert!(q.out_start_ms + q.in_delay_ms + 1_600 < a.stop_ms, "{q:?}");
        assert_eq!(q.out_start_ms + q.out_fade_end_ms, a.duration_ms);
        assert_eq!(q.out_start_ms + q.reverb.unwrap().send.end_ms, a.stop_ms);
        assert!(q.duration_ms <= room.max_len);
        assert_eq!(play(&b, Room { max_len: 1_500, ..room }, &s), p);
        let recent = AutoMixSettings { previous: Some(TransitionKind::ReverbWash), ..s.clone() };
        assert_eq!(play(&b, room, &recent), p);
        b.vocal_start_ms = 1_700;
        assert_eq!(play(&b, room, &s), p, "keep a quiet first word in the clear");
        b.head = None;
        assert_eq!(play(&b, room, &s), p);
    }

    #[test]
    fn a_spoken_tag_survives_the_space_before_the_music() {
        let (mut a, mut b, room, s) = pair();
        a.stop_ms = 59_500;
        a.vocal_end_ms = 59_450;
        b.vocal_start_ms = 90;
        b.vocal_end_ms = 25_000;
        let head = b.head.as_mut().unwrap();
        head.levels[1..4].fill(135);
        head.mids[1..4].fill(135);
        head.highs[1..4].fill(135);
        let mut p = blank(TransitionKind::MixRampFade, a.stop_ms, 0, 500, String::new());
        p.in_fade_end_ms = MIN_FADE_MS;
        at_stop(&mut p, &a, &b, room, &s);
        assert_eq!(p.out_start_ms + p.in_delay_ms, a.stop_ms);
        assert_eq!(p.in_start_ms, 0);
        assert!(p.in_fade_end_ms - p.in_delay_ms <= b.vocal_start_ms, "{p:?}");
        assert_eq!(p.reverb.unwrap().freeze_ms, 0);
    }

    #[test]
    fn landing_after_a_roll_needs_the_upbeat_and_a_confirmed_bar() {
        use crate::types::Beat;
        let (mut a, mut b, room, _) = pair();
        a.outro_stability = 0.91;
        b.intro_end_ms = 10_500;
        b.intro_beats = vec![
            Beat { at_ms: 9_900, downbeat: false, sure: true },
            Beat { at_ms: 10_500, downbeat: true, sure: true },
            Beat { at_ms: 11_106, downbeat: false, sure: true },
        ];
        let p = wash(6_000);
        let land = |b: &TrackAnalysis| after_roll(&p, &a, b, room, 2_000, 500);
        let q = land(&b).unwrap();
        assert_eq!(q.in_start_ms + 2_000 - q.in_delay_ms, b.intro_end_ms);
        assert!(q.in_start_ms < b.intro_beats[0].at_ms);
        assert_eq!(q.echo.unwrap().delay_ms, 600);
        assert!(q.in_low_pass.unwrap().end_ms > 2_000);
        let free = TrackAnalysis { outro_stability: 0.0, ..a.clone() };
        assert!(after_roll(&p, &free, &b, room, 2_000, 500).is_none());
        assert_eq!(p.out_start_ms, q.out_start_ms);
        b.intro_beats[2].sure = false;
        assert!(land(&b).is_none());
        b.intro_beats[2].sure = true;
        b.intro_beats[2].at_ms += 300;
        assert!(land(&b).is_none());
        b.intro_beats[2].at_ms -= 300;
        b.vocal_start_ms = 8_100;
        b.vocal_end_ms = 30_000;
        assert!(land(&b).is_none(), "never jump over a lyric");
        // A line two beats after the landing comes in as the second repeat dies.
        b.vocal_start_ms = 11_706;
        assert!(land(&b).unwrap().echo.unwrap().duck.is_none(), "as loud as the band");
        let mut soft = b.clone();
        soft.head.as_mut().unwrap().levels[58..].fill(72);
        let duck = land(&soft).unwrap().echo.unwrap().duck.expect("a murmured line");
        assert_eq!(duck.at_ms + duck.len_ms, 2_000 + 1_206);
        b.vocal_start_ms = 8_100;
        b.vocal_end_ms = 0;
        b.intro_beats.insert(0, Beat { at_ms: 7_000, downbeat: false, sure: true });
        assert!(land(&b).is_none(), "never jump over a confirmed beat");
    }

    #[test]
    fn meet_the_drum_after_the_swell_without_cutting_the_last_word() {
        use crate::types::Beat;
        let (mut a, mut b, room, s) = pair();
        a.vocal_end_ms = 52_000;
        b.intro_beats = vec![Beat { at_ms: 7_045, downbeat: false, sure: false }];
        let head = b.head.as_mut().unwrap();
        head.levels[..35].fill(64);
        head.mids[..35].fill(66);
        head.highs[..35].fill(84);
        head.parts[35..45].fill(36);
        let p = wash(6_000);
        let mix = |b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Hit { at: 2_000, beat: 500 }.shape(&mut m, &a, b, room, &s);
            m
        };
        let q = mix(&b);
        assert_eq!(q.in_start_ms + 2_000 - q.in_delay_ms, 7_045, "{q:?}");
        assert_eq!((q.out_start_ms, q.out_fade_start_ms, q.out_fade_end_ms), (50_000, 1_750, 2_125));
        assert_eq!(q.in_start_ms, 6_000);
        assert_eq!(q.low_pass, None);
        assert_eq!(q.reverb.unwrap().send, p.reverb.unwrap().send);
        b.intro_beats[0].at_ms = 9_000;
        assert_eq!(first_pulse(&b, 6_000), Some(7_100), "an unmetered roll, not the next bar");
        b.intro_beats.push(Beat { at_ms: 6_100, downbeat: true, sure: true });
        assert_eq!(mix(&b), p, "keep a confirmed beat");
        b.intro_beats.pop();
        b.vocal_start_ms = 6_500;
        b.vocal_end_ms = 9_000;
        assert_eq!(mix(&b), p, "keep two voices apart");
        b.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[36..45].fill(160);
        assert_eq!(mix(&b), p, "one stray hit is not a roll");
    }

    #[test]
    fn a_kick_inside_a_level_block_cannot_count_as_its_own_pickup() {
        let (a, mut b, ..) = pair();
        let mut p = blank(TransitionKind::ReverbWash, 50_000, 4_175, 8_000, String::new());
        p.in_fade_end_ms = 1_500;
        p.out_fade_start_ms = 1_750;
        p.out_fade_end_ms = 2_125;
        let head = b.head.as_mut().unwrap();
        head.levels[..30].fill(120);
        head.mids[..30].fill(120);
        head.highs[..30].fill(120);
        let levels = bridge::hit_levels(&a, &b, 52_000, 6_175).unwrap();
        assert!(levels.pickup < -40.0 && levels.attack.abs() < 0.1);
        assert!(forecast(&p, &a, &b, 2_000).unwrap().preview < 0.01);
    }

    #[test]
    fn a_repeated_line_must_really_be_starting_at_the_cut() {
        let (mut a, ..) = pair();
        a.exit_ms = 50_000;
        a.vocal_end_ms = 50_000;
        let choice = |from| {
            let mut m = wash(0);
            m.out_start_ms = from;
            moves::Segue { plan: m, worth: 0.0, entrance: Some(Entrance::Start { at: 2_000, beat: 500 }) }
        };
        let choices = [choice(50_000), choice(48_000)];
        let mut scores = [
            super::super::SwitchScore { index: 0, score: 1.0, gap: 0.25 },
            super::super::SwitchScore { index: 1, score: 0.0, gap: 0.0 },
        ];
        assert_eq!(before_refrain(&choices, &scores, &scores[0], &a), None);
        let voice = 3 * Edge::LEVELS;
        a.tail.as_mut().unwrap().parts[voice + 259..voice + 264].fill(40);
        assert_eq!(before_refrain(&choices, &scores, &scores[0], &a), Some(1));
        scores[1].gap = 2.0;
        assert_eq!(before_refrain(&choices, &scores, &scores[0], &a), None);
        scores[1].gap = 0.0;
        a.vocal_end_ms = 50_800;
        assert_eq!(before_refrain(&choices, &scores, &scores[0], &a), None);
    }

    #[test]
    fn a_grid_beat_in_the_silence_gives_way_to_the_actual_stop() {
        let (mut a, _, room, _) = pair();
        a.stop_ms = 51_500;
        a.silence_end_ms = 51_600;
        let mut p = wash(0);
        let mix = |p: &TransitionPlan, a: &TrackAnalysis| {
            let mut m = p.clone();
            meet_stop(&mut m, a, room, 2_000, 500);
            m
        };
        let m = mix(&p, &a);
        assert_eq!(m.out_start_ms + m.in_delay_ms, a.stop_ms);
        assert_eq!(m.reverb, p.reverb);
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 257] = 30;
        let m = mix(&p, &a);
        assert!((a.stop_ms + 1..a.stop_ms + STEP).contains(&(m.out_start_ms + m.in_delay_ms)));
        a.vocal_end_ms = 51_800;
        assert_eq!(mix(&p, &a), p, "the singer carries on");
        a.vocal_end_ms = 0;
        p.in_delay_ms = 1_000;
        p.in_fade_start_ms = 1_000;
        assert_eq!(mix(&p, &a), p, "already carrying the pickup");
    }

    #[test]
    fn a_beat_match_can_meet_the_drums_before_the_outro_finishes_ringing() {
        use crate::types::{Beat, Bend};
        let (mut a, mut b, room, _) = pair();
        a.outro_stability = 0.9;
        a.outro_bpm = 120.0;
        a.exit_ms = 55_000;
        a.stop_ms = 56_080;
        a.outro_beats = (0..8).map(|i| Beat { at_ms: 56_000 - (7 - i) * 500, sure: true, downbeat: i % 4 == 3 }).collect();
        b.intro_stability = 0.9;
        b.intro_bpm = 120.0 / 1.04;
        b.intro_beats = vec![Beat { at_ms: 12_000, sure: true, downbeat: true }];
        b.head.as_mut().unwrap().levels[..50].fill(72);
        b.head.as_mut().unwrap().parts[50..65].fill(36);
        let mut m = blank(TransitionKind::BeatMatched, 48_000, 0, 6_000, String::new());
        m.tempo_ratio = 1.04;
        m.bend = Some(Bend { start_ms: 2_000, end_ms: 6_000 });
        m.bass_swap = Some(BassSwap { at_ms: 5_000, len_ms: 1_000, cut_hz: BASS_CUT_HZ });
        m.fader_ride = Some(FaderRide { window: Window { start_ms: 6_000, end_ms: 16_000 }, db: 4.0, approach: None, outgoing: false });
        let play = |b: &TrackAnalysis, room| super::super::quiet::through_build(&m, &a, b, room);
        let q = play(&b, room).unwrap();
        let meet = q.bend.unwrap().end_ms;
        let swap = q.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, meet);
        assert!((q.in_song_ms(meet as f64) - 12_000.0).abs() <= 1.0);
        assert!((q.out_start_ms as f64 + q.out_song_ms(meet as f64) - 56_000.0).abs() <= 1.0);
        assert!(q.out_fade_end_ms >= meet + 3_900 && q.duration_ms <= room.max_len);
        assert!(q.fader_ride.is_none(), "the drums are loud enough on their own");
        assert!(play(&b, Room { max_len: 10_000, ..room }).is_none());
        b.vocal_start_ms = 11_000;
        b.vocal_end_ms = 30_000;
        assert!(play(&b, room).is_none());
        b.vocal_end_ms = 0;
        b.intro_beats[0].sure = false;
        assert!(play(&b, room).is_none());
        b.intro_beats[0].sure = true;
        b.head.as_mut().unwrap().parts[51..65].fill(160);
        assert!(play(&b, room).is_none(), "a single hit cannot carry the beat");
    }

    #[test]
    fn a_growing_instrumental_can_reach_the_recorded_stop() {
        use crate::types::Beat;
        let (mut a, mut b, room, s) = pair();
        a.silence_end_ms = 60_000;
        a.stop_ms = 59_800;
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(32);
        let head = b.head.as_mut().unwrap();
        for (band, attenuation) in [(&mut head.levels, 0), (&mut head.mids, 2), (&mut head.highs, 20)] {
            band[..54].fill(86 + attenuation);
            band[54..74].fill(44 + attenuation);
        }
        b.intro_beats = (0..24).map(|i| Beat { at_ms: 500 + i * 650, downbeat: i % 4 == 0, sure: true }).collect();
        let mut m = blank(TransitionKind::ReverbWash, 51_800, 0, 6_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 3_600;
        m.out_fade_start_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: BASS_CUT_HZ });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis, room| {
            let mut p = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut p, a, b, room, &s);
            p
        };
        let end = |p: &TransitionPlan| p.out_start_ms + p.out_fade_end_ms;
        let p = play(&a, &b, room);
        assert_eq!(end(&p), a.stop_ms, "{p:?}");
        assert_eq!(p.in_start_ms, 0);
        assert!(p.out_fade_end_ms - p.in_delay_ms >= 10_800);
        assert!(p.duration_ms <= room.max_len);
        let shorter = Room { out_dur: 58_000, ..room };
        assert!(end(&play(&a, &b, shorter)) <= shorter.out_dur);
        a.gap_ms = 58_000;
        a.gap_end_ms = 59_000;
        assert!(end(&play(&a, &b, room)) <= a.gap_ms);
        a.gap_ms = 0;
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        assert_eq!(end(&play(&a, &b, room)), end(&m), "leave a wash of noise behind");
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(32);
        b.vocal_start_ms = 5_000;
        b.vocal_end_ms = 40_000;
        let voice = play(&a, &b, room);
        assert!(voice.out_fade_end_ms - voice.in_delay_ms <= b.vocal_start_ms);
    }

    #[test]
    fn a_quiet_pickup_can_come_in_earlier_without_turning_it_up() {
        let (mut a, mut b, room, s) = pair();
        a.tail = Some(edge(36));
        let head = b.head.as_mut().unwrap();
        for (band, attenuation) in [(&mut head.levels, 0), (&mut head.mids, 2), (&mut head.highs, 20)] {
            band[..60].fill(80 + attenuation);
            band[60..115].fill(42 + attenuation);
        }
        let mut m = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 3_600;
        m.out_fade_start_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: 180.0 });
        Entrance::Start { at: 2_000, beat: 500 }.shape(&mut m, &a, &b, room, &s);

        // A lift to the song's usual level would jump over the last
        // quiet bar. Keep its original dynamics and cover the wait.
        assert!(m.out_fade_end_ms - m.in_delay_ms >= 12_000, "{m:?}");
        assert!(m.fader_ride.is_none());
        assert_eq!(m.out_start_ms + m.out_fade_end_ms, a.duration_ms);
        assert_eq!(m.in_start_ms, 0);
    }

    #[test]
    fn a_quiet_figure_needs_time_to_emerge_before_the_old_song_fades() {
        let (a, mut b, room, s) = pair();
        let mut m = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 3_600;
        m.out_fade_start_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: BASS_CUT_HZ });
        let play = |b: &TrackAnalysis, room| {
            let mut x = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut x, &a, b, room, &s);
            x
        };
        assert_eq!(play(&b, room), m, "the opening already carries the handoff");
        let head = b.head.as_mut().unwrap();
        for (band, attenuation) in [(&mut head.levels, 0), (&mut head.mids, 2), (&mut head.highs, 20)] {
            band[..35].fill(78 + attenuation);
            band[35..80].fill(44 + attenuation);
        }
        let q = play(&b, room);
        assert_eq!(q.in_start_ms, 0, "keep every note of the pickup");
        assert_eq!(q.out_start_ms + q.out_fade_end_ms, a.duration_ms);
        assert!(q.out_fade_end_ms - q.in_delay_ms > 7_000, "{q:?}");
        let ride = q.fader_ride.unwrap();
        assert!(ride.db <= 8.0 && ride.window.end_ms <= q.in_delay_ms + 16_000);
        assert!(q.duration_ms <= room.max_len);
        assert!(play(&b, Room { max_len: 6_000, ..room }).duration_ms <= 6_000);
        b.vocal_start_ms = 4_100;
        b.vocal_end_ms = 50_000;
        let q = play(&b, room);
        assert_eq!(q.out_fade_end_ms - q.in_delay_ms, 4_000, "leave the opening line in the clear");
        b.vocal_end_ms = 0;
        let mut distant = b.clone();
        let intro = distant.head.as_mut().unwrap();
        intro.levels[..100].fill(78);
        intro.mids[..100].fill(80);
        intro.highs[..100].fill(98);
        let q = play(&distant, room);
        assert_eq!(q.out_fade_end_ms - q.in_delay_ms, 4_000, "the search limit is not a musical cue");
        b.head.as_mut().unwrap().parts[..32].fill(32);
        assert_eq!(play(&b, room), m, "don't run a second beat underneath");
        b.head.as_mut().unwrap().levels.truncate(10);
        assert_eq!(play(&b, room), m, "missing measurements are not silence");
    }

    #[test]
    fn a_sharp_pickup_answers_a_sustained_word_but_can_overlap_a_drum_fill() {
        let (mut a, mut b, room, s) = pair();
        let n = Edge::LEVELS;
        // The last loud block ends at 56 s. Vocal timing alone says
        // the line goes on for longer, even after the singer stops.
        a.vocal_end_ms = 57_000;
        let tail = a.tail.as_mut().unwrap();
        let head = b.head.as_mut().unwrap();
        for (old, new, offset) in [(&mut tail.levels, &mut head.levels, 0), (&mut tail.mids, &mut head.mids, 2), (&mut tail.highs, &mut head.highs, 20)] {
            old[n - 20..].fill(130);
            new[..8].fill(90 + offset);
            new[8..].fill(36 + offset);
        }
        let mut m = blank(TransitionKind::ReverbWash, 54_000, 0, 6_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 3_600;
        m.out_fade_start_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 4_000, len_ms: 1_000, cut_hz: BASS_CUT_HZ });
        let play = |a: &TrackAnalysis| {
            let mut x = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut x, a, &b, room, &s);
            x.out_start_ms + x.in_delay_ms + 1_600
        };
        let drum = play(&a);
        a.tail.as_mut().unwrap().parts[4 * n - 25..4 * n - 20].fill(32);
        let sung = play(&a);
        assert!(drum < 56_000, "a pickup can anticipate the last beat: {drum}");
        assert_eq!(sung, 56_000, "let the last syllable finish");
    }

    #[test]
    fn a_quiet_singer_needs_the_midrange_before_the_first_word() {
        let (mut a, mut b, room, s) = pair();
        let mut m = blank(TransitionKind::ReverbWash, 50_000, 0, 10_000, String::new());
        m.fade_curve = FadeCurve::SineSquared;
        m.in_delay_ms = 2_000;
        m.in_fade_start_ms = 2_000;
        m.in_fade_end_ms = 5_200;
        m.out_fade_start_ms = 2_000;
        m.bass_swap = Some(BassSwap { at_ms: 6_000, len_ms: 2_000, cut_hz: BASS_CUT_HZ });
        let play = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut x = m.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut x, a, b, room, &s);
            x
        };
        b.vocal_start_ms = 2_400;
        b.vocal_end_ms = 50_000;
        let h = b.head.as_mut().unwrap();
        for (band, attenuation) in [(&mut h.levels, 0), (&mut h.mids, 2), (&mut h.highs, 20)] {
            band[..12].fill(74 + attenuation);
            band[12..35].fill(50 + attenuation);
            band[35..100].fill(44 + attenuation);
        }
        let q = play(&a, &b);
        assert!(q.in_fade_end_ms < q.in_delay_ms + b.vocal_start_ms, "{q:?}");
        assert_eq!(q.in_start_ms, 0);
        assert_eq!(q.out_fade_end_ms, q.in_delay_ms + b.vocal_start_ms + 4_000);
        assert!(q.out_eq.unwrap().mid.unwrap().db < 0.0);
        assert!(q.fader_ride.unwrap().db > 0.0);
        a.vocal_end_ms = 54_000;
        assert_eq!(play(&a, &b), m, "the old singer still has the floor");
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().levels[12..35].fill(26);
        assert_eq!(play(&a, &b), m, "the singer already comes in at full level");
    }

    #[test]
    fn a_quiet_start_can_use_the_last_beat_but_not_two_drummers() {
        let (mut a, mut b, room, s) = pair();
        a.silence_end_ms = 56_000;
        let p = wash(0);
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Start { at: 2_000, beat: 500 }.shape(&mut m, a, b, room, &s);
            m
        };
        assert_eq!(mix(&a, &b), p, "the song starts loud");
        let head = b.head.as_mut().unwrap();
        head.levels[..2].fill(72);
        head.mids[..2].fill(74);
        head.highs[..2].fill(92);
        let held = mix(&a, &b);
        assert_eq!(held.in_delay_ms, 2_000);
        assert!(held.out_fade_end_ms > 2_400 && held.out_fade_end_ms < 3_000);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
        assert_eq!(mix(&a, &b), p);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(160);
        a.stop_ms = 51_600;
        let tail = a.tail.as_mut().unwrap();
        tail.levels[258..].fill(72);
        tail.mids[258..].fill(74);
        tail.highs[258..].fill(92);
        let early = mix(&a, &b);
        assert_eq!(early.in_delay_ms, 1_400, "leave a block for the end of the last accent");
        assert_eq!(early.in_start_ms, 0);
        assert_eq!(early.out_fade_end_ms, p.out_fade_end_ms);
        a.vocal_end_ms = 51_850;
        assert_eq!(mix(&a, &b), p);
    }

    #[test]
    fn a_vocal_answer_respects_the_actual_sound_on_either_side_of_a_word() {
        let (mut a, mut b, room, s) = pair();
        let release = 1_000;
        let mut p = blank(TransitionKind::MixRampFade, 50_000, 0, 3_000, String::new());
        p.out_fade_start_ms = release;
        p.in_delay_ms = 1_280;
        p.in_fade_start_ms = 1_280;
        p.in_fade_end_ms = 1_300;
        p.bass_swap = Some(BassSwap { at_ms: 1_155, len_ms: 125, cut_hz: BASS_CUT_HZ });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Reply { beat: 500 }.shape(&mut m, a, b, room, &s);
            m
        };
        b.vocal_end_ms = 24_000;
        assert_eq!(mix(&a, &b), p, "the last note is still up");
        a.tail.as_mut().unwrap().levels[255..].fill(72);
        assert_eq!(mix(&a, &b).in_delay_ms, release, "don't leave a hole after the shout");
        b.head.as_mut().unwrap().levels[..2].fill(72);
        assert_eq!(mix(&a, &b), p, "don't move more than a beat");
        b.head.as_mut().unwrap().levels[1] = 30;
        let moved = mix(&a, &b);
        assert_eq!((moved.in_start_ms, moved.in_delay_ms), (0, release - STEP));
        let swap = moved.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, release);

        a.tail = Some(edge(30));
        a.tail.as_mut().unwrap().parts[3 * Edge::LEVELS + 254] = 32;
        a.vocal_end_ms = 51_000;
        a.vocals.push(crate::types::VocalSpan { start_ms: 48_000, end_ms: 51_500 });
        b.head = Some(edge(30));
        let held = mix(&a, &b);
        assert_eq!(held.out_fade_start_ms, 1_500);
        assert!(held.in_delay_ms >= held.out_fade_start_ms);
        assert_eq!(held.duration_ms, p.duration_ms);
        b.vocal_start_ms = 4_000;
        assert_eq!(mix(&a, &b), p, "a later singer leaves room for the word");
    }

    #[test]
    fn a_count_in_keeps_the_beat_but_leaves_the_previous_chord_out() {
        let (_, mut b, _, _) = pair();
        let n = Edge::LEVELS;
        let head = b.head.as_mut().unwrap();
        head.parts[2 * n + 20..2 * n + 25].fill(46);
        // A little of the chord rings over the last two beats.
        head.parts[2 * n + 25] = 50;
        assert!(detached_pickup(&b, 4_000, 6_000, 500));
        b.head.as_mut().unwrap().parts[20..25].fill(30);
        assert!(!detached_pickup(&b, 4_000, 6_000, 500), "a full drum bar");
        b.head.as_mut().unwrap().parts[20..25].fill(160);
        b.head.as_mut().unwrap().parts[2 * n + 25..2 * n + 30].fill(46);
        assert!(!detached_pickup(&b, 4_000, 6_000, 500), "a continuous riff");
    }

    #[test]
    fn a_bright_riff_follows_the_last_audible_vowel_even_on_a_recorded_fade() {
        let (mut a, mut b, room, s) = pair();
        a.tail = Some(edge(38));
        let tail = a.tail.as_mut().unwrap();
        tail.highs.fill(94);
        let i = Edge::LEVELS - 8_000 / STEP as usize;
        let voice = 3 * Edge::LEVELS + i;
        tail.parts[voice - 5..=voice].fill(42);
        // The last full bar ends earlier than the word really does.
        a.vocal_end_ms = 50_500;
        a.vocals.push(crate::types::VocalSpan { start_ms: 49_000, end_ms: 52_510 });
        b.intro_bpm = 150.0;
        b.vocal_start_ms = 7_400;
        b.vocal_end_ms = 57_000;
        b.head.as_mut().unwrap().highs.fill(40);
        let mut p = wash(7_400);
        p.reverb = None;
        p.duration_ms = 5_000;
        p.out_fade_start_ms = 2_000;
        p.out_fade_end_ms = 5_000;
        p.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: BASS_CUT_HZ });
        p.high_pass = Some(Sweep { start_ms: 2_000, end_ms: 5_000, from_hz: 20.0, to_hz: 300.0 });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Hit { at: 2_000, beat: 500 }.shape(&mut m, a, b, room, &s);
            m
        };
        let m = mix(&a, &b);
        assert_eq!((m.out_start_ms, m.in_start_ms, m.in_delay_ms), (50_500, 5_800, 400));
        assert_eq!(m.in_start_ms + m.in_fade_end_ms - m.in_delay_ms, 7_400);
        assert_eq!(m.out_start_ms + m.duration_ms, 55_000);
        assert_eq!(m.high_pass.unwrap().end_ms, m.duration_ms);
        assert_eq!(m.highs_in.unwrap().at_ms + m.highs_in.unwrap().len_ms, 2_000);
        assert_eq!(m.bass_swap, p.bass_swap);
        b.vocals.push(crate::types::VocalSpan { start_ms: 5_100, end_ms: 6_800 });
        assert_eq!(mix(&a, &b), p, "no cutting in on a word before the pickup");
        b.vocals.clear();
        // Nobody has listened to this opening. Its bars know of a line across the pickup.
        let bars = |voice| TrackAnalysis {
            vocal_start_ms: 1_000, head: b.head.clone().map(|head| Edge { parts: vec![], ..head }),
            intro_bars: (0..30).map(|i| crate::types::BarProfile { start_ms: i * 2_000, voice, ..Default::default() }).collect(), ..b.clone()
        };
        assert_eq!(mix(&a, &bars(1.0)), p);
        assert_eq!(mix(&a, &bars(0.2)).in_start_ms, 5_800, "a quiet bar is no line");
        a.tail.as_mut().unwrap().parts[voice + 3] = 38;
        assert_eq!(mix(&a, &b), p, "the old voice returns on the new beat");
        a.tail.as_mut().unwrap().parts[voice + 3] = 160;
        a.tail.as_mut().unwrap().highs.fill(46);
        assert_eq!(mix(&a, &b), p, "a level treble band needs no extra treatment");
    }

    #[test]
    fn only_a_rising_riff_can_overlap_the_last_drum_stroke() {
        let (mut a, mut b, room, s) = pair();
        b.intro_bpm = 90.0;
        b.intro_beats.push(crate::types::Beat { at_ms: 6_000, downbeat: true, sure: true });
        let band = super::super::ear::BAND * Edge::LEVELS;
        let head = b.head.as_mut().unwrap();
        head.parts[..29].fill(32);
        head.parts[29] = 46;
        head.parts[band + 29] = 42;
        head.parts[band + 30..band + 35].fill(34);
        let mut p = wash(6_000);
        p.reverb = None;
        p.out_fade_start_ms = 2_000;
        p.out_fade_end_ms = p.duration_ms;
        p.bass_swap = Some(BassSwap { at_ms: 1_875, len_ms: 125, cut_hz: BASS_CUT_HZ });
        p.high_pass = Some(Sweep { start_ms: 2_000, end_ms: p.duration_ms, from_hz: 20.0, to_hz: 300.0 });
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Hit { at: 2_000, beat: 500 }.shape(&mut m, a, b, room, &s);
            m
        };
        a.tail.as_mut().unwrap().parts[..260].fill(32);
        assert_eq!(mix(&a, &b), p, "the old groove keeps playing");
        a.tail.as_mut().unwrap().levels[261..].fill(54);
        let m = mix(&a, &b);
        assert_eq!((m.in_start_ms, m.in_delay_ms, m.in_fade_start_ms), (5_667, 1_667, 1_667));
        assert_eq!(m.in_start_ms + m.in_fade_end_ms - m.in_delay_ms, 6_000);
        assert_eq!(m.bass_swap, p.bass_swap);
        assert_eq!((m.high_pass, m.out_start_ms, m.duration_ms), (p.high_pass, p.out_start_ms, p.duration_ms));
        a.vocal_end_ms = 51_900;
        assert_eq!(mix(&a, &b), p, "keep the last word clear");
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[band + 29] = 160;
        assert_eq!(mix(&a, &b), p, "a lone hit has no pickup");
        b.head.as_mut().unwrap().parts[band + 29] = 42;
        b.head.as_mut().unwrap().parts[29] = 30;
        assert_eq!(mix(&a, &b), p, "the second drummer is still in front");
    }

    #[test]
    fn a_dry_hit_needs_a_fading_exit_and_a_clear_pickup() {
        let (mut a, mut b, room, s) = pair();
        let mut p = blank(TransitionKind::ReverbWash, 50_000, 5_980, 6_000, String::new());
        p.fade_curve = FadeCurve::SineSquared;
        p.in_delay_ms = 1_980;
        p.in_fade_start_ms = 1_980;
        p.in_fade_end_ms = 2_000;
        p.out_fade_start_ms = 2_000;
        let mix = |a: &TrackAnalysis, b: &TrackAnalysis| {
            let mut m = p.clone();
            Entrance::Hit { at: 2_000, beat: 500 }.shape(&mut m, a, b, room, &s);
            m
        };
        assert_eq!(mix(&a, &b), p, "no gap on the last beat");
        a.tail = Some(edge(56));
        let head = b.head.as_mut().unwrap();
        head.levels[..30].fill(48);
        head.mids[..30].fill(50);
        head.highs[..30].fill(68);
        let m = mix(&a, &b);
        assert_eq!((m.in_start_ms, m.in_delay_ms, m.in_fade_end_ms), (4_000, 0, 2_000));
        assert!(m.reverb.is_none());
        b.vocal_start_ms = 5_500;
        b.vocal_end_ms = 10_000;
        assert_eq!(mix(&a, &b), p, "don't pick up half a line");
        b.vocal_end_ms = 0;
        a.tail.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
        b.head.as_mut().unwrap().parts[..Edge::LEVELS].fill(30);
        assert_eq!(mix(&a, &b), p, "avoid a second drummer at a different tempo");
    }

    #[test]
    fn a_single_hit_is_not_a_sustained_swell() {
        let (a, mut b, ..) = pair();
        let mut p = blank(TransitionKind::BeatMatched, 45_000, 0, 14_000, String::new());
        p.in_fade_end_ms = 1_000;
        p.out_fade_start_ms = 12_000;
        let at = 4_000;
        assert!(!swells(&p, &a, &b, at));
        b.head.as_mut().unwrap().mids[20] = 4;
        assert!(!swells(&p, &a, &b, at), "one loud stroke");
        b.head.as_mut().unwrap().mids[20..30].fill(22);
        assert!(swells(&p, &a, &b, at), "both riffs sustain");
        b.head.as_mut().unwrap().mids.truncate(35);
        assert!(!swells(&p, &a, &b, at), "missing the following phrase");
    }

    #[test]
    fn the_previous_bar_needs_an_eligible_cut_and_an_instrumental_ending() {
        let (mut a, mut b, room, s) = pair();
        let tail = a.tail.as_mut().unwrap();
        tail.levels[250..].fill(60);
        tail.mids[250..].fill(62);
        tail.highs[250..].fill(80);
        let head = b.head.as_mut().unwrap();
        head.levels[..60].fill(44);
        head.mids[..60].fill(46);
        head.highs[..60].fill(64);
        let riff = |start| {
            let mut p = blank(TransitionKind::ReverbWash, start, 6_000, 10_000, String::new());
            p.fade_curve = FadeCurve::SineSquared;
            p.in_fade_end_ms = 4_500;
            p.out_fade_start_ms = 6_000;
            p.bass_swap = Some(BassSwap { at_ms: 5_875, len_ms: 125, cut_hz: BASS_CUT_HZ });
            p.fader_ride = Some(FaderRide { outgoing: false, approach: None, window: Window { start_ms: 5_875, end_ms: 6_000 }, db: 2.0 });
            moves::Segue { plan: p, worth: 0.0, entrance: Some(Entrance::Hit { at: 6_000, beat: 500 }) }
        };
        let current = riff(46_000);
        let previous = riff(44_000);
        let eligible = || [&previous, &current].into_iter();
        let mut m = current.plan.clone();
        earlier_bar(&current, eligible(), &a, &b).unwrap().shape(&mut m, &a, &b, room, &s);
        assert_eq!(m.out_start_ms, 44_000);
        assert_eq!(m.in_start_ms, 6_000);
        let swap = m.bass_swap.unwrap();
        assert_eq!(swap.at_ms + swap.len_ms, 6_000);
        assert!(earlier_bar(&current, [&current].into_iter(), &a, &b).is_none());
        a.vocal_end_ms = 45_000;
        assert!(earlier_bar(&current, eligible(), &a, &b).is_none());
        a.vocal_end_ms = 0;
        b.head.as_mut().unwrap().parts[..60].fill(30);
        assert!(earlier_bar(&current, eligible(), &a, &b).is_none());
    }
}
