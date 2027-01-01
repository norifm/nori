use super::balance::heard;
use super::run_up::CROWD_S;
use super::super as plan;
use super::{Levels, STEP};
use crate::automix::mixer::fader_gains;
use crate::automix::plan::{Room, sings_after, sings_before};
use crate::automix::trust;
use crate::types::{
    FadeCurve, HeldBack, Opening, Part, Reverb, TrackAnalysis, TransitionKind, TransitionPlan, VocalDuck,
    Window,
};

/// Where both leads sing in `m`, every [`STEP`], ms into it, while the old song is not gone and the new one's singer is
/// not held back.
fn sing_together<'m>(m: &'m TransitionPlan, a: &'m TrackAnalysis, b: &'m TrackAnalysis) -> impl Iterator<Item = i64> + 'm {
    let end = (m.out_fade_start_ms + m.out_fade_end_ms) / 2;
    let start = m.held_back.filter(|h| h.part == Part::Voice).map_or(m.in_heard_ms(), |h| h.at_ms);
    (start + STEP / 2..end).step_by(STEP as usize).filter(move |&t| m.out_sung(t as f64) && plan::moves::both_lead(m, a, b, t as f64))
}

/// Keep the outgoing backing through the handoff. Its lead may leave
/// during a rest if it would otherwise return over the incoming verse.
pub(in super::super) fn part_singers(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, together: i64) -> bool {
    let Some(swap) = m.bass_swap.filter(|_| plan::can_hold_singers() && m.kind.beat_matched() && m.out_loop.is_none()) else { return false };
    let place = |t: i64| m.out_start_ms as f64 + m.out_heard_ms(t as f64);
    let sings = |t: i64, db: f32| plan::moves::sings_over(a, a.tail.as_ref(), true, place(t), db);
    // A synth or a stray shout can leak into the vocal channel. Only
    // remove a returning lead that carries the melody for several beats.
    let Some(tail) = a.tail.as_ref() else { return false };
    let voice = tail.part(plan::ear::VOICE);
    let start = (a.duration_ms - voice.len() as i64 * STEP).max(0);
    let band = tail.part(plan::ear::BAND);
    let i = |t| ((place(t) - start as f64) / STEP as f64).max(0.0) as usize;
    let end = i(m.out_fade_end_ms).min(voice.len());
    let lead = |&j: &usize| voice[j] <= band[j] && -0.5 * f32::from(voice[j]) >= a.lufs - plan::moves::LEAD_UNDER_DB;
    let returns = |&t: &i64| (i(t)..end).filter(lead).nth(5).is_some();
    let quiet = |&t: &i64| sings(t, trust::REST_DB) == Some(false);
    let from = (swap.at_ms - PARTS_BEFORE_MS).max(0);
    let rest = (from..m.out_fade_end_ms).step_by(STEP as usize).find(quiet).filter(returns);
    // A verse can start several bars before the bass changes. If the
    // last line runs through it, try the gap just before the verse.
    let rest = rest.or_else(|| {
        let bar = plan::bar_ms(a).min(m.duration_ms as f64) as i64;
        if together > swap.at_ms - bar || together >= from { return None; }
        let start = (m.in_heard_ms() - bar).max(together - 3 * bar).max(0);
        (start..=together).rev().step_by(STEP as usize).find(quiet).filter(returns)
    });
    let Some(rest) = rest else { return false };
    // Brass can leak into the vocal channel. Before the incoming fade
    // is over, keep a full bar of the outgoing refrain unless a lead
    // enters before its last word. Leave room for short tags as usual.
    let bar = plan::bar_ms(a);
    if rest < m.in_fade_end_ms && (swap.at_ms - rest) as f64 >= bar && sings_after(a, place(rest))
        && (i(rest)..end).filter(lead).count() as f64 * STEP as f64 >= bar
    {
        let last = m.wall_of_out_heard((a.vocal_end_ms - m.out_start_ms) as f64);
        let until = m.in_start_ms + m.in_song_ms(last.min(m.out_fade_end_ms as f64)).round() as i64;
        let measured = b.head.as_ref().is_some_and(|e| e.part(plan::ear::VOICE).len() as i64 * STEP >= until);
        if measured && b.vocal_start_ms >= until && b.vocal_end_ms > b.vocal_start_ms
            && plan::moves::lead_from(b, m.in_start_ms).is_none_or(|t| t >= until)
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
pub(in super::super) fn cuts_refrain(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> bool {
    let Some(tail) = a.tail.as_ref() else { return false };
    let data = tail.part(plan::ear::VOICE);
    let voice = Levels { start: (a.duration_ms - data.len() as i64 * STEP).max(0), data };
    let bar = plan::bar_ms(a);
    let end = plan::faded_out(m).1.round() as i64;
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
pub(in super::super) fn answer_rest(m: &mut TransitionPlan, b: &TrackAnalysis) {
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
pub(in super::super) fn loses_both_leads(p: &TransitionPlan, b: &TrackAnalysis) -> bool {
    let Some(hold) = p.held_back.filter(|h| h.part == Part::Voice) else { return false };
    let Some(off) = singer_leaves(p) else { return false };
    let from = p.in_heard_ms().max(hold.from_ms);
    // Count the actual music, including any rate changes during the hold.
    let song = |t| p.in_start_ms as f64 + p.in_song_ms(t as f64);
    let (at, release) = (song(from), song(hold.at_ms));
    let bar = plan::bar_ms(b);
    if p.in_loop.is_some() || off >= hold.at_ms as f64 || release - at < 2.0 * bar || b.vocal_end_ms <= b.vocal_start_ms
        || b.drop_ms > 0 && release <= (b.drop_ms + STEP) as f64
        || plan::moves::first_lead(b).is_none_or(|t| t > p.in_start_ms + bar as i64) {
        return false;
    }
    // Let the exposed-voice checks hear a drumless opening when
    // there are no timed words to confirm what would be lost.
    if b.vocals.is_empty() && plan::moves::opens_on_voice(b) { return false; }
    // Don't mistake an instrumental intro with isolated shouts for a verse.
    let lost = (at as i64 + STEP / 2..release as i64).step_by(STEP as usize).filter(|&t| {
        plan::moves::sings_over(b, b.head.as_ref(), false, t as f64, plan::moves::LEAD_UNDER_DB) == Some(true)
    });
    let missing = lost.count() as f64 * STEP as f64;
    missing >= 2.0 * bar && missing >= 0.5 * (release - at)
}

/// On a near tie prefer the original recording. A long stretch of
/// separated backing exposes vocal remnants, especially when both
/// decks have had their singer removed.
pub(in super::super) fn separation_cost(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let wait = m.held_back.filter(|h| h.part == Part::Voice && h.at_ms > h.from_ms).map_or(0.0, |h| {
        plan::SHORTEN_COST + plan::SOONER_COST * (h.at_ms - h.from_ms) as f64 / 1000.0
    });
    let Some(at) = singer_leaves(m) else { return wait };
    // The old lead is most exposed before the bass changes hands
    // or when the next singer has yet to come in.
    let before_bass = m.bass_swap.map_or(0.0, |s| ((s.at_ms - PARTS_BEFORE_MS) as f64 - at).max(0.0));
    let first = m.wall_of_in_song((b.vocal_start_ms - m.in_start_ms) as f64).max(m.in_delay_ms as f64);
    let exposed = (first.min(m.out_fade_end_ms as f64) - at).clamp(0.0, 12_000.0);
    let early = plan::SHORTEN_COST * (1.0 + (before_bass + exposed) / 1000.0);
    // Count at most a phrase. Charging the whole decay makes it
    // cheaper to bury the next line behind a slow fade instead.
    let tail = (m.out_fade_end_ms as f64 - at).clamp(0.0, 4.0 * plan::bar_ms(a));
    let both = if wait > 0.0 && tail > 0.0 { plan::SHORTEN_COST } else { 0.0 };
    early + wait + both + plan::SOONER_COST * tail / 1000.0
}

/// Two singers at one level are heard as a clash, a line of one with the other well under it is not: until the bass
/// changes hands the new song's voice band is let down for the old one. The old one's never is, or its line is heard cut.
pub(in super::super) fn keep_voices_apart(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    let Some(swap) = m.bass_swap.filter(|_| m.kind.beat_matched()) else { return };
    let gone = swap.at_ms + swap.len_ms;
    let gone = singer_leaves(m).map_or(gone, |at| gone.min(at.round() as i64));
    let both = sing_together(m, a, b).filter(|&t| t < gone).count() as i64 * STEP;
    if both as f64 > 1000.0 * CROWD_S {
        let beat = (plan::bar_ms(b) / f64::from(b.beats_per_bar.max(1))) as i64;
        m.vocal_duck = Some(VocalDuck { until_ms: gone, release_ms: beat.max(plan::VOCAL_RELEASE_MS).min(gone), db: plan::SECOND_VOICE_DB, hz: plan::VOCAL_DUCK_HZ });
    } else if m.out_unsung_from_ms.is_some() || plan::moves::lead_overlap(m, a, b) < CROWD_S {
        // Not from an opening with nobody singing in it.
        m.vocal_duck = None;
    }
}

/// Hold the incoming singer through the overlap. Return the number of seconds of singing lost.
/// `clash` gives the first and last moments the two leads compete, in mix time.
pub(in super::super) fn hold_singer(m: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, clash: Option<(i64, i64)>) -> f64 {
    if !plan::can_hold_singers() || !m.kind.beat_matched() || m.held_back.is_some() {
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
    if !m.out_sung(first as f64 + 1000.0 * plan::CLASH_LEAST_S) {
        return 0.0;
    }
    let song = m.in_start_ms as f64 + m.in_song_ms((last + STEP / 2) as f64);
    let beat = plan::bar_ms(b) / f64::from(b.beats_per_bar.max(1));
    let Some(bar) = b.intro_bars.iter().map(|x| x.start_ms as f64).find(|&t| t >= song - 0.5 * beat) else { return 0.0 };
    let downbeat = (m.wall_of_in_song(bar - m.in_start_ms as f64).round() as i64).min(m.duration_ms);
    // The next line can start before the downbeat. Release in a measured
    // rest after the clash. sings_over also checks the neighboring blocks.
    let at_ms = (last + STEP..downbeat).step_by(STEP as usize).find(|&t| {
        let ms = m.in_start_ms as f64 + m.in_sample_ms(t as f64);
        plan::moves::sings_over(b, b.head.as_ref(), false, ms, plan::moves::LEAD_UNDER_DB) == Some(false)
    }).unwrap_or(downbeat);
    let sung = (m.in_heard_ms()..at_ms).step_by(STEP as usize).filter(|&t| plan::moves::next_leads(m, b, t as f64));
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
pub(in super::super) fn after_fade(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, beats: &plan::warp::Kept) -> Option<TransitionPlan> {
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
        || plan::moves::first_lead(b)? < b.vocal_start_ms - 3 * STEP
    {
        return None;
    }
    // A window that mutes the incoming singer can look much better once
    // unmuted. Don't promote one that cuts through the old singer's line.
    let old_lead = |ms| plan::moves::sings_over(a, a.tail.as_ref(), true, ms, plan::moves::LEAD_UNDER_DB) == Some(true);
    let stop = m.out_start_ms as f64 + m.out_held_ms();
    if old_lead(stop - STEP as f64) && old_lead(stop + (2 * STEP) as f64) {
        return None;
    }
    let bar = plan::bar_ms(b);
    let bars = ((end - first) / bar).round();
    if !(1.0..=2.0).contains(&bars) {
        return None;
    }
    // The incoming stretcher needs to be running when the bend begins.
    let delay = m.wall_of_in_song(bars * bar).round() as i64;
    if delay < m.in_heard_ms() + LATER_LEAST_MS || delay > swap - plan::MIN_FADE_MS || m.bend.is_some_and(|bend| delay > bend.start_ms) {
        return None;
    }
    let mut q = m.clone();
    q.in_delay_ms = delay;
    (q.in_fade_start_ms, q.in_fade_end_ms) = (delay, swap);
    q.vocal_duck = None;
    q.held_back = None;
    if q.wall_of_in_song(first) < (m.out_fade_end_ms - 2 * STEP) as f64 || !plan::warp::entrance_holds(&q, beats, swap as f64) {
        return None;
    }
    let beat = (plan::bar_ms(a) / plan::bar_beats(a) as f64) as i64;
    let end = q.out_start_ms as f64 + q.out_heard_ms(q.out_fade_end_ms as f64);
    if old_lead(end - beat as f64) {
        q.out_fade_start_ms = q.out_fade_start_ms.max(q.out_fade_end_ms - 3 * beat);
    }
    q.reason += ", first line after the fade";
    Some(q)
}

/// A studio fade can repeat a chorus through a quiet solo entrance.
/// Wait out the repeat and let the last accent ring into the new voice.
pub(in super::super) fn after_refrain(m: &TransitionPlan, a: &TrackAnalysis, room: Room) -> Option<TransitionPlan> {
    let Opening::Lead { window, from_db, to_db } = m.opening? else { return None };
    if m.out_tail.is_none() || m.vocal_duck.is_none() || window.start_ms != m.in_delay_ms
        || m.in_delay_ms == 0 || m.in_loop.is_some() || m.out_loop.is_some() || m.held_back.is_some()
        || a.exit_ms <= 0 || !a.vocals.is_empty() || a.gap_ms > 0 || a.stop_ms > 0 {
        return None;
    }
    let bar = plan::bar_ms(a).round() as i64;
    let beat = bar / plan::bar_beats(a);
    if !(300..=800).contains(&beat) || a.vocal_end_ms < a.exit_ms + 2 * bar { return None; }
    let voice = a.tail.as_ref()?.part(plan::ear::VOICE);
    let lead = Levels { start: (a.duration_ms - voice.len() as i64 * STEP).max(0), data: voice };
    let first = m.out_start_ms + m.in_delay_ms;
    if lead.db(first, 3)? < a.lufs - plan::moves::LEAD_UNDER_DB { return None; }
    let end = plan::fades_out(a, first as f64)?;
    let at = a.outro_bars.iter().find(|x| {
        let t = x.start_ms;
        if t < first || t as f64 >= end || t > a.silence_end_ms.min(room.out_dur)
            || x.repeat4.is_none_or(|v| v < 0.65) || x.pulse < 0.5 || x.voice < 0.5 {
            return false;
        }
        let line = lead.db(t - 3 * beat, 3);
        let rest = lead.db(t - 2 * STEP, 2);
        line.zip(rest).is_some_and(|(sung, quiet)| sung > a.lufs - plan::moves::LEAD_UNDER_DB && quiet < sung - 8.0)
    })?.start_ms;
    let delay = at - m.out_start_ms;
    let length = window.end_ms - window.start_ms;
    let fade = delay - beat / 2;
    if delay < 3 * beat || delay + length + beat > m.duration_ms
        || plan::Ending::of(a, room.out_dur).skipped((m.out_start_ms + fade) as f64) > plan::MAX_SKIP_MS as f64 {
        return None;
    }
    let mut next = plan::blank(TransitionKind::ReverbWash, m.out_start_ms, m.in_start_ms, m.duration_ms,
        "first line after the fading refrain".into());
    next.fade_curve = FadeCurve::SineSquared;
    next.in_delay_ms = delay;
    next.in_gain_db = m.in_gain_db;
    next.out_gain_db = m.out_gain_db;
    next.in_fade_start_ms = delay;
    next.in_fade_end_ms = delay + plan::DECLICK_MS as i64;
    next.out_fade_start_ms = fade - 3 * beat / 4;
    next.out_fade_end_ms = fade;
    next.opening = Some(Opening::Lead { window: Window { start_ms: delay, end_ms: delay + length }, from_db, to_db });
    next.reverb = Some(Reverb {
        send: Window { start_ms: delay - 3 * beat, end_ms: fade }, decay_s: 2.1, wet_db: -3.0, low_cut_hz: 310.0,
        freeze_ms: 0, fill_break: false, phrase_db: None, landing_db: None,
    });
    Some(next)
}

/// The new song let in only `bars` bars before it takes over. Seconds of its singing that are not heard for it; None where it
/// comes in no sooner than that anyway.
pub(in super::super) fn enter_later(m: &mut TransitionPlan, b: &TrackAnalysis, bars: f64) -> Option<f64> {
    let swap = m.bass_swap.filter(|_| m.kind.beat_matched() && m.opening.is_none())?;
    let lands = m.in_song_ms((swap.at_ms + swap.len_ms) as f64);
    let enters = m.in_heard_ms();
    let at = m.wall_of_in_song(lands - bars * plan::bar_ms(b)).round() as i64;
    // Rounding a bar against the swap can leave a one-millisecond fade.
    if at < enters + LATER_LEAST_MS || swap.at_ms - at < plan::MIN_FADE_MS {
        return None;
    }
    let sung = (enters..at).step_by(STEP as usize).filter(|&t| plan::moves::next_leads(m, b, t as f64)).count();
    let rise = (m.in_fade_end_ms - enters).clamp(0, swap.at_ms - at);
    (m.in_fade_start_ms, m.in_fade_end_ms) = (at, at + rise);
    Some(sung as f64 * STEP as f64 / 1000.0)
}

/// Coming in this much later is another entrance, ms.
pub(super) const LATER_LEAST_MS: i64 = 1_000;

/// A late entrance can hide the rest of a line. The quiet first third
/// of the rise costs words. For an exposed opening, also count the time
/// the faders and mid cut keep the singer 6 dB below the old backing.
pub(in super::super) fn under_fader(m: &TransitionPlan, b: &TrackAnalysis, late: bool) -> f64 {
    let exposed = m.in_loop.is_none() && plan::moves::opens_on_voice(b);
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
        (t < quiet || voice < 0.5 * old) && plan::moves::next_leads(m, b, t as f64)
    });
    sung.count() as f64 * STEP as f64 / 1000.0
}

/// How near two voices are to clash, dB.
const CLASH_NEAR_DB: f64 = 8.0;

/// Seconds two leads sing about as loud as each other in `m`.
pub(in super::super) fn voices_clash(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
    let heard = heard(m, a, b, m.duration_ms);
    let near = |t: &i64| heard.as_ref().and_then(|h| h.get((t / STEP) as usize)).is_none_or(|x| (x.1 - x.2).abs() < CLASH_NEAR_DB);
    sing_together(m, a, b).filter(near).count() as f64 * STEP as f64 / 1000.0
}

/// How long both songs are heard side by side in `m`, seconds: a second counts whole while they are within
/// [`SIDE_BY_SIDE_DB`] of each other and not at all from [`HIDDEN_DB`] on. None without levels.
pub(in super::super) fn together(m: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) -> Option<f64> {
    Some(side_by_side(&heard(m, a, b, m.duration_ms)?, a, b))
}

/// [`together`] of a mix [`heard`] to its end.
pub(super) fn side_by_side(heard: &[(i64, f64, f64)], a: &TrackAnalysis, b: &TrackAnalysis) -> f64 {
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
pub(super) const BASS_GONE: f64 = 0.8;
/// About how much of a song without its bass is in the band a voice is turned down in.
pub(super) const VOICE_SHARE: f64 = 0.8;
const SIDE_BY_SIDE_DB: f64 = 6.0;
const HIDDEN_DB: f64 = 12.0;
/// This far under its loudness a song is not heard, whatever the other one does.
const SILENT_DB: f64 = 22.0;
