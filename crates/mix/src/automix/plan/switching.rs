//! A clean switch instead of an overlap, where that is better to hear.
use super::*;

/// Prefer the common beat unless it leaves a gap or two exposed singers.
/// Check the replacement with the same faders and parts as the beat match.
pub(super) fn clearer_switch(mix: &TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, ear: &ear::Ear) -> Option<TransitionPlan> {
    if s.filter_effects {
        let pair = Pair { a, b: Some(b), room, s, why_not: VOCALS_OVERLAP };
        let held = mix.held_back.is_some_and(|h| h.part == crate::types::Part::Voice && h.at_ms - h.from_ms >= 1_000);
        if !held && mix.fader_ride.is_some_and(|r| !r.outgoing && r.db <= -6.0) {
            if let Some(pickup) = moves::over_fade(&pair, b, ear) { return Some(pickup); }
        }
        let alternate = if held {
            moves::trade_bar(mix, &pair, b).or_else(|| moves::last_bar(&pair, b)).or_else(|| moves::answer_on_kick(mix, &pair, b))
        } else {
            moves::after_signoff(mix, &pair, b)
                .or_else(|| moves::spoken_outro(mix, &pair, b))
                .or_else(|| moves::answer_chord(mix, &pair, b))
                .or_else(|| moves::answer_on_kick(mix, &pair, b))
        };
        if let Some(mut m) = alternate.filter(|m| ear.hole(m) <= HOLE_MATCHED_MOST && ear.hear(m).voices_s <= CLASH_LEAST_S) {
            m.takeover_ms = bridge::takeover(&m, a, b);
            return Some(m);
        }
    }
    let hole = ear.hole(mix);
    let gap = hole > HOLE_MATCHED_MOST;
    let before = (a.vocal_end_ms > mix.out_start_ms && b.vocal_end_ms > 0).then(|| ear.hear(mix));
    // A short call and response at the recorded tempo can work. Try
    // the intact recordings when separation still leaves several
    // competing lines, a loop crowds and then cuts the last word, or
    // a verse is sacrificed for an instrumental intro.
    let stretched = (mix.tempo_ratio - 1.0).abs() * 100.0 > VARISPEED_MAX_PCT;
    let verse = mix.out_unsung_from_ms.is_some_and(|at| sings_after(a, at as f64 + SUNG_BARS * bar_ms(a))
        && !sings_before(b, mix.in_start_ms as f64 + SUNG_BARS * bar_ms(b)));
    let hollow = before.is_some_and(|h| h.holes_s >= HOLLOW_S);
    let clash = hollow || before.is_some_and(|h| h.voices_s > CLASH_FREE_S
        || stretched && mix.in_loop.is_some() && h.voices_s > CLASH_LEAST_S && h.cut_s > LINE_LOST_S
        || stretched && mix.out_unsung_from_ms.is_some() && h.voices_s > CLASH_LEAST_S
            && (verse || h.clash_ms.is_some_and(|(first, last)| last - first > 4_000)));
    // If even the first bar of a solo line plays behind a closed
    // fader, try answering with it. Keep a direct cut to the drop on
    // a steady beat when the song opens with a short vocal tag.
    let bar = bar_ms(b);
    let buried = mix.in_start_ms as f64 + mix.in_song_ms(mix.in_heard_ms() as f64) > b.vocal_start_ms as f64 + bar
        && (mix.out_glide.is_some() || (b.vocal_start_ms - b.silence_start_ms) as f64 > bar / bar_beats(b) as f64)
        && moves::opens_on_voice(b) && moves::solo_pickup(b) && moves::strong_pickup(b);
    let solo = buried || moves::starts_solo(b)
        && (mix.in_fade_end_ms - mix.in_delay_ms > MIN_FADE_MS || mix.in_start_ms > b.vocal_start_ms + MIN_FADE_MS);
    if !gap && !clash && !solo {
        return None;
    }
    let why_not = if clash { VOCALS_OVERLAP } else if solo { "the first voice would be buried" } else { "on one beat both sink" };
    let pair = Pair { a, b: Some(b), room, s, why_not };
    if s.filter_effects && clash {
        if let Some(mut answer) = moves::after_return(&pair, b) {
            soften(&mut answer);
            // Until the old fader moves we're hearing the recorded pause
            // before the last word. Count any gap the switch itself makes.
            let heard = ear.hear(&answer);
            if ear.hole_from(&answer, answer.out_fade_start_ms) <= HOLE_MATCHED_MOST && heard.voices_s <= CLASH_LEAST_S
                && heard.cut_s <= LINE_LOST_S && opening_cost(&answer, b, s.style) <= OPENING_SUNG_COST {
                answer.takeover_ms = bridge::takeover(&answer, a, b);
                return Some(answer);
            }
        }
    }
    // Judge each possible handoff before choosing one. The highest
    // scoring switch can cut a line that the very next bar preserves.
    let backed = !clash && hole <= HOLE_FREE && mix.held_back.is_none()
        && !sings_after(a, mix.out_start_ms as f64) && mix.in_start_ms <= b.vocal_start_ms + MIN_FADE_MS;
    clean_switch(&pair, Some(ear), |x| {
        let opens_singing = buried || b.vocal_end_ms > 0 && b.vocal_start_ms <= x.plan.in_start_ms + MIN_FADE_MS;
        if x.opening > OPENING_SUNG_COST || !x.keeps_lines(a, b, before)
            || !clash && x.score <= SWITCH_LEAST && !(opens_singing && (solo || x.gap <= HOLE_FREE)) {
            return false;
        }
        // Keep a steady instrumental under the opening when a switch
        // would leave several seconds with nothing behind the voice.
        if backed && x.plan.opening.is_some() && ear.hole(x.plan) > HOLE_MATCHED_MOST {
            return false;
        }
        // A quiet coda can lead into the next instrumental pickup
        // without losing the line that follows. A bare voice after
        // the same pause would leave both songs without a beat.
        x.gap <= HOLE_MATCHED_MOST || hollow && x.plan.in_start_ms + MIN_FADE_MS < b.vocal_start_ms
            && x.plan.in_start_ms < b.silence_start_ms + MIN_FADE_MS
            && ear.hole_from(x.plan, x.plan.out_fade_start_ms) <= HOLE_MATCHED_MOST
    }).map(|mut m| {
        if m.plan.kind == TransitionKind::ReverbWash {
            if let Some(answer) = moves::answer_ending(&m.plan, &pair, b) {
                let heard = ear.hear(&answer);
                // A solo pickup can have its own rests after the handoff.
                let gap = if answer.in_start_ms > b.vocal_start_ms { ear.hole_at_entry(&answer) } else { ear.hole(&answer) };
                if heard.voices_s <= CLASH_LEAST_S && gap <= HOLE_MATCHED_MOST {
                    return answer;
                }
            }
        }
        if let Some(entrance) = m.entrance {
            entrance.shape(&mut m.plan, a, b, room, s);
            m.plan.takeover_ms = bridge::takeover(&m.plan, a, b);
        }
        m.plan
    })
}

/// One measurement supplies both the ranking and the limits a switch
/// has to meet to replace a mix on the beat.
pub(super) struct Switch<'a> {
    pub(super) plan: &'a TransitionPlan,
    pub(super) heard: ear::Heard,
    pub(super) gap: f64,
    pub(super) opening: f64,
    pub(super) score: f64,
}

impl Switch<'_> {
    pub(super) fn keeps_lines(&self, a: &TrackAnalysis, b: &TrackAnalysis, before: Option<ear::Heard>) -> bool {
        let m = self.plan;
        let h = self.heard;
        let end = m.out_start_ms as f64 + m.out_heard_ms(m.out_fade_end_ms as f64);
        // A lyric timestamp can span a long instrumental tail. Check
        // for an actual lead where the old deck would go quiet.
        if before.is_some_and(|old| old.holes_s >= HOLLOW_S) && sings_after(a, end + MIN_FADE_MS as f64)
            && (moves::vocal_tail(a, end, bar_ms(a)) || a.vocals.iter().any(|v| v.start_ms as f64 > end))
        {
            return false;
        }
        if h.cut_s > LINE_LOST_S {
            // The cut estimate includes singing under the fade. Allow a
            // last word to trail off if it still finishes, loses less of
            // the line and clears several seconds of competing voices.
            return h.cut_s <= CLASH_FREE_S && h.voices_s <= CLASH_LEAST_S
                && before.is_some_and(|old| old.voices_s > CLASH_FREE_S && old.cut_s >= h.cut_s)
                && !sings_after(a, end) && !moves::vocal_tail(a, end, bar_ms(a));
        }
        // A breath before the first word can be shared when it lets
        // the two singers finish their lines in turn.
        h.voices_s <= CLASH_LEAST_S || h.voices_s <= CLASH_FREE_S
            && before.is_some_and(|old| old.holes_s >= HOLLOW_S || old.voices_s >= 3.0 * h.voices_s)
            && h.clash_ms.is_some_and(|(_, t)| m.in_start_ms as f64 + m.in_song_ms(t as f64) < b.vocal_start_ms as f64)
    }
}

pub(super) struct SwitchScore {
    pub(super) index: usize,
    pub(super) score: f64,
    pub(super) gap: f64,
}

/// What a DJ does with two songs that cannot play on one beat: the old one finishes, or is left whole at the end of a phrase,
/// and the next one hits on that beat. None where the next song has no such moment. Only then: of 33 rated mixes that were
/// not on one beat 73 % were bad, of 17 on one beat with a song bent by 16 % or more 12 %.
pub(super) fn clean_switch(p: &Pair, ear: Option<&ear::Ear>, allow: impl Fn(Switch<'_>) -> bool) -> Option<moves::Segue> {
    let (a, b, style) = (p.a, p.b?, p.s.style);
    let solo = moves::starts_solo(b);
    let pickup = moves::solo_pickup(b);
    let early = pickup && moves::opens_on_voice(b);
    let lead = early && moves::strong_pickup(b);
    let mut choices = moves::segues(p);
    // The last loud block can be a hidden track. A switch timed to
    // that block sounds clean in isolation but leaves the entire gap
    // before it. Only leave early when the ending fits the skip budget.
    let hidden = hidden_track(a, p.room.out_dur);
    let scores: Vec<_> = choices.iter().enumerate().filter_map(|(index, m)| {
        if hidden.is_some_and(|(start, end)| {
            let from = m.plan.out_start_ms as f64;
            from + m.plan.in_heard_ms() as f64 > start + MIN_FADE_MS as f64
                || from + m.plan.out_held_ms() > end
        }) { return None; }
        if !protection::keeps_ending(&m.plan, a, b, p.room.out_dur, p.room.slows) || !protection::keeps_opening(&m.plan, b, p.room.in_dur) { return None; }
        let Some(ear) = ear else {
            let sung = sung_cost(&m.plan, Some(a), Some(b), style);
            let score = m.worth - sung - hole_cost(bridge::sag(&m.plan, a, b).unwrap_or_default());
            return Some(SwitchScore { index, score, gap: 0.0 });
        };
        let mut heard = ear::Heard { dip_db: 0.0, lull_s: 0.0, ..ear.hear(&m.plan) };
        // An unaccompanied first line brings the energy down by design.
        // Still count a gap between the songs, and any overlapping voices.
        let exposed = solo && m.plan.in_start_ms <= b.vocal_start_ms + MIN_FADE_MS
            || pickup && (0..=MIN_FADE_MS).contains(&(b.vocal_start_ms - m.plan.in_start_ms))
            || early && (heard.voices_s == 0.0 || lead)
                && m.plan.in_start_ms as f64 + m.plan.in_song_ms(m.plan.in_fade_end_ms as f64) <= b.vocal_start_ms as f64;
        if exposed {
            heard.falls_db = 0.0;
            heard.no_bass_s = 0.0;
        }
        let lifted = exposed && matches!(m.plan.opening, Some(crate::types::Opening::Lead { .. }));
        let gap = if lifted { ear.hole_at_entry(&m.plan) } else { ear.hole(&m.plan) };
        let opening = opening_cost(&m.plan, b, style);
        // When an instrumental ending carries the next song from its
        // start, a gap before the two meet costs as much as on the beat.
        let instrumental = !exposed && m.plan.in_start_ms < b.silence_start_ms + MIN_FADE_MS
            && a.exit_ms > 0 && a.exit_ms >= m.plan.out_start_ms - crate::types::Edge::LEVEL_MS
            && !sings_after(a, m.plan.out_start_ms as f64);
        let lost = if instrumental { HOLE_MATCHED_COST * (gap - HOLE_FREE).max(0.0) } else { hole_cost(gap) };
        let score = m.worth - (CLEAN_HEARD * heard.cost() + opening) - lost;
        allow(Switch { plan: &m.plan, heard, gap, opening, score }).then_some(SwitchScore { index, score, gap })
    }).collect();
    let best = scores.iter().max_by(|x, y| x.score.total_cmp(&y.score))?;
    let mut winner = pickup_on_fade(&choices, &scores, best, a, b);
    if winner != best.index {
        let earlier = scores.iter().map(|x| &choices[x.index]);
        if let Some(entrance) = handoff::earlier_bar(&choices[winner], earlier, a, b) {
            choices[winner].entrance = Some(entrance);
        }
    } else if let Some(exit) = handoff::before_refrain(&choices, &scores, best, a) {
        winner = exit;
    }
    let mut m = choices.swap_remove(winner);
    soften(&mut m.plan);
    m.plan.takeover_ms = bridge::takeover(&m.plan, a, b);
    Some(m)
}

/// A bare hit after a brief dip sounds like a cut. Count the first
/// part of the dip too when two instrumental pickups land the same
/// hit on the same beat. Keep the chosen phrase on both decks.
pub(super) fn pickup_on_fade(choices: &[moves::Segue], scores: &[SwitchScore], best: &SwitchScore, a: &TrackAnalysis, b: &TrackAnalysis) -> usize {
    let m = &choices[best.index].plan;
    let dry = |p: &TransitionPlan| p.kind == TransitionKind::ReverbWash && p.reverb.is_none() && p.low_pass.is_none();
    let hit = m.in_start_ms + m.in_fade_end_ms - m.in_delay_ms;
    let at = m.out_start_ms + m.in_fade_end_ms;
    if best.gap <= 0.0 || !dry(m) || m.in_fade_end_ms - m.in_delay_ms > DECLICK_MS as i64
        || sings_before(b, hit as f64) || moves::first_lead(b).is_some_and(|t| t < hit)
        || !bridge::hit_levels(a, b, at, hit).is_some_and(|l| l.pickup >= 1.0 && l.attack >= 2.0) {
        return best.index;
    }
    let mut winner = (best.index, best.score);
    for candidate in scores {
        let p = &choices[candidate.index].plan;
        if candidate.gap >= best.gap || !dry(p) || p.in_fade_end_ms - p.in_delay_ms < MIN_FADE_MS || sings_after(a, p.out_start_ms as f64)
            || (p.out_start_ms + p.out_fade_start_ms).abs_diff(at) > 1
            || (p.in_start_ms + p.out_fade_start_ms - p.in_delay_ms).abs_diff(hit) > 1 {
            continue;
        }
        let covered = best.gap.min(HOLE_FREE) - candidate.gap.min(HOLE_FREE);
        let adjusted = candidate.score + HOLE_COST * covered;
        if adjusted > winner.1 { winner = (candidate.index, adjusted); }
    }
    winner.0
}

/// What a switch is worth at least to be made for a mix on the beat ([`HOLE_MATCHED_MOST`]).
pub(super) const SWITCH_LEAST: f64 = 0.0;

/// What it costs a DJ's mix that everything sinks between the two songs, whichever of them is quiet there: that is heard as a
/// stop and a new start. A breath before a hit is free.
pub(super) fn hole_cost(sunk: f64) -> f64 {
    HOLE_COST * (sunk - HOLE_FREE).max(0.0)
}

/// Per dB and second of that, and how much of it is a breath.
pub(super) const HOLE_COST: f64 = 0.3;
pub(super) const HOLE_FREE: f64 = 2.0;
/// The same in the score of a mix on the beat, where a breath before the drop was liked.
pub(super) const HOLE_MATCHED_COST: f64 = 0.5;
pub(super) const HOLE_MATCHED_FREE: f64 = 5.0;
/// And from here on it is none.
pub(super) const HOLE_MATCHED_MOST: f64 = 8.0;

/// What how a switch is heard counts against that.
pub(super) const CLEAN_HEARD: f64 = 0.2;

/// The same moves a few bars sooner where they sink, for a song whose ending dies before the next one is up. Whole
/// bars of it, so what lands on its downbeats still does.
pub(super) fn leave_sooner(candidates: &mut Vec<Move>, a: &TrackAnalysis, b: &TrackAnalysis, room: Room) {
    use TransitionKind as K;
    let ending = Ending::of(a, room.out_dur);
    let bar = bar_ms(a);
    for i in 0..candidates.len() {
        let m = &candidates[i].plan;
        if !matches!(m.kind, K::MixRampFade | K::ReverbWash | K::FilterRide | K::FilterOut | K::EchoOut | K::BeatlessBlend) || bridge::sag(m, a, b).is_none_or(|s| s < SAG_FREE) {
            continue;
        }
        for bars in 1..=SOONER_BARS {
            let m = &candidates[i];
            let start = m.plan.out_start_ms - (bars as f64 * bar).round() as i64;
            if start < a.silence_start_ms || ending.skipped(start as f64 + m.plan.out_held_ms()) > MAX_SKIP_MS as f64 {
                break;
            }
            let reason = format!("{}, {bars} bars sooner", m.plan.reason);
            candidates.push(Move { plan: TransitionPlan { out_start_ms: start, reason, ..m.plan.clone() }, worth: m.worth });
        }
    }
}
