//! The last touches to a chosen mix: its ending, effects, tempo and what is left to mend.
use super::*;

/// The most a filter's cutoff moves, octaves a second, and between which cutoffs it is heard to, Hz. Faster, it is an
/// edge that runs down the song and not a song that steps back.
pub(super) const SWEEP_OCTAVES: f32 = 0.8;
pub(super) const SWEEP_HEARD_HZ: (f32, f32) = (60.0, 12_000.0);

/// Holds the filters to [`SWEEP_OCTAVES`], whatever the tempo made of the bars they were given. The outgoing song's stop
/// short of where they were going; the incoming song's start sooner, and less closed where that is not enough. The
/// quick exits, whose speed is the effect, stay.
pub(super) fn soften(p: &mut TransitionPlan) {
    use TransitionKind as K;
    if matches!(p.kind, K::EchoOut | K::FilterOut | K::Brake | K::LoopRamp) {
        return;
    }
    let heard = |hz: f32| hz.clamp(SWEEP_HEARD_HZ.0, SWEEP_HEARD_HZ.1);
    let most = |s: &Sweep| 2f32.powf(SWEEP_OCTAVES * (s.end_ms - s.start_ms).max(0) as f32 / 1000.0);
    for s in [&mut p.low_pass, &mut p.high_pass].into_iter().flatten() {
        s.to_hz = if s.to_hz < s.from_hz { s.to_hz.max(heard(s.from_hz) / most(s)) } else { s.to_hz.min(heard(s.from_hz) * most(s)) };
    }
    let enters = p.in_heard_ms();
    for s in [&mut p.in_low_pass, &mut p.in_high_pass].into_iter().flatten() {
        let needs = (heard(s.to_hz) / heard(s.from_hz)).log2().abs() / SWEEP_OCTAVES * 1000.0;
        s.start_ms = s.start_ms.min((s.end_ms - needs.ceil() as i64).max(enters));
        s.from_hz = if s.from_hz < s.to_hz { s.from_hz.max(heard(s.to_hz) / most(s)) } else { s.from_hz.min(heard(s.to_hz) * most(s)) };
    }
}

/// A mix on the beat made ready to play. Seconds of the next song's singing that are not heard for it.
pub(super) fn finish_matched(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Known) -> f64 {
    // What is left of the old song goes down slowly to its own end, not to a murmur at once.
    if let Some(tail) = p.out_tail.filter(|_| s.style == MixStyle::Dj) {
        let sung = |t: i64| sings_after(a, p.out_start_ms as f64 + p.out_heard_ms(t as f64)) && sings_before(b, p.in_start_ms as f64 + p.in_song_ms(tail.end_ms as f64));
        let bars = if sung(p.out_fade_end_ms) { LET_GO_BARS.0 } else { LET_GO_BARS.1 };
        // No further than its beats are known to hold: two grooves apart are for a murmur only.
        let kept = beats_hold(p, a, known.beats);
        let holds = if kept == i64::MAX { tail.end_ms } else { outro_in_mix(p, kept as f64) };
        let holds = holds.min(slows_at(p, room));
        let end = tail.end_ms.min(p.out_fade_end_ms + (bars * bar_ms(a)).round() as i64);
        // A grid can extend through a ringing chord after the drums have
        // stopped. Leave that stretched chord low under a new singer.
        let stretched = p.out_glide.is_some() || p.bend.is_some() || !p.out_rates.is_empty();
        let under_voice = stretched && kept == a.silence_end_ms && (1..kept).contains(&a.mixramp_end_ms)
            && outro_in_mix(p, a.mixramp_end_ms as f64) <= p.out_fade_end_ms
            && sings_before(b, p.in_start_ms as f64 + p.in_song_ms(end as f64));
        if !under_voice && end <= holds && end > p.out_fade_end_ms {
            p.out_tail = None;
            p.out_fade_end_ms = end;
        } else {
            // Never at once, though.
            p.out_fade_end_ms = p.out_fade_end_ms.max(p.out_fade_start_ms + bar_ms(a).round() as i64).min(tail.end_ms);
        }
    }
    let unheard = finish_mix(p, a, b, room, s, Some(known));
    soften(p);
    p.takeover_ms = bridge::takeover(p, a, b);
    unheard
}

/// A scored move made ready to play: its ending played out, the voices' faders, the lead cleared and the levels
/// bridged. A beat-matched one comes with the first two done.
pub(super) fn finish_move(p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings) {
    if let Some(a) = a.filter(|_| !p.kind.beat_matched()) {
        play_out(p, a, b, room, s);
        if let Some(b) = b.filter(|_| matches!(p.kind, TransitionKind::FilterRide | TransitionKind::FilterOut | TransitionKind::ReverbWash)) {
            voice_faders(p, a, b, s);
        }
    }
    if let Some((a, b)) = a.zip(b) {
        let known = p.kind.beat_matched().then(|| (warp::Kept::of(a, b), ear::Ear::of(a, b)));
        finish_mix(p, a, b, room, s, known.as_ref().map(|(beats, ear)| Known { beats, ear: ear.as_ref() }));
    }
}

/// Seconds of the next song's singing that are not heard for it. `known` for a mix on the beat.
pub(super) fn finish_mix(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Option<Known>) -> f64 {
    moves::clear_lead(p, a, b, s);
    // Two songs on one beat hold each other up: a room to fill a rest in one of them is a pulsing haze over both, and a
    // fader moved for it opens a hole in the mix.
    let alone = s.style == MixStyle::ShortBlend || !p.kind.beat_matched();
    if alone {
        moves::carry_break(p, a, b, s);
    }
    bridge::wait_for_the_next(p, a, b);
    bridge::open_once_alone(p, a, b);
    if s.filter_effects {
        if alone {
            bridge::support(p, a, b, room);
            bridge::finish_room(p, a, b);
        }
        bridge::lift(p, a, b, s.style);
        if s.style == MixStyle::Dj {
            return polish(p, a, b, room, s, known);
        }
    }
    0.0
}

/// A DJ's mix laid out, made to be heard as one: the bass handed over as soon as it may be, the old song let go over bars,
/// one singer at a time, the next song from under the old one. Seconds of the next song's singing not heard for it.
pub(super) fn polish(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis, room: Room, s: &AutoMixSettings, known: Option<Known>) -> f64 {
    bridge::swap_sooner(p, a, b);
    bridge::swap_once_free(p, a);
    let Some(Known { beats, ear }) = known.filter(|_| p.kind.beat_matched()) else {
        surface(p, a, b);
        return 0.0;
    };
    let_go_slowly(p, a, b, room, s, beats);
    let holds = holds_singers(s);
    let Some(ear) = ear else {
        // Up to the last word at full level, which the easing then turns down.
        let unheard = if holds { bridge::hold_singer(p, a, b, None) } else { 0.0 };
        surface(p, a, b);
        return unheard;
    };
    // As it is; with the next singer waiting; or with the next song let in later: whatever leaves one singer at a time and
    // no hole where the other one was.
    let mut best: Option<(f64, f64, TransitionPlan)> = None;
    let mut heard = |mut q: TransitionPlan, unheard: f64, late_s: f64| {
        surface(&mut q, a, b);
        let unheard = unheard + bridge::under_fader(&q, b, late_s > 0.0);
        let h = ear.hear(&q);
        // Where two sing, ms the next song has played: its tempo moves as the mix is laid out.
        let clash = h.clash_ms.filter(|_| h.voices_s > CLASH_LEAST_S).map(|(x, y)| (q.in_song_ms(x as f64), q.in_song_ms(y as f64)));
        let cost = h.cost() + unheard_cost(unheard) + SHORTEN_COST * late_s;
        if best.as_ref().is_none_or(|b| cost < b.0 - 1e-9) {
            best = Some((cost, unheard, q));
        }
        clash
    };
    let hold = |m: &mut TransitionPlan, (first, last): (f64, f64)| {
        let clash = (m.wall_of_in_song(first).round() as i64, m.wall_of_in_song(last).round() as i64);
        bridge::hold_singer(m, a, b, Some(clash))
    };
    if let Some(clash) = heard(p.clone(), 0.0, 0.0) {
        if let Some(reply) = bridge::answer(p, a, b, beats) {
            let late_s = (reply.in_heard_ms() - p.in_heard_ms()) as f64 / 1000.0;
            heard(reply, 0.0, late_s);
        }
        let mut held = p.clone();
        if holds {
            let unheard = hold(&mut held, clash);
            heard(held, unheard, 0.0);
        }
        let mut parted = p.clone();
        let together = p.wall_of_in_song(clash.0).round() as i64;
        if holds && s.part_singers && bridge::part_singers(&mut parted, a, b, together) {
            if let Some(clash) = heard(parted.clone(), 0.0, 0.0) {
                let unheard = hold(&mut parted, clash);
                heard(parted, unheard, 0.0);
            }
        }
        for bars in ENTER_LATER_BARS {
            let mut later = p.clone();
            let Some(unheard) = bridge::enter_later(&mut later, b, bars) else { continue };
            let late_s = (later.in_heard_ms() - p.in_heard_ms()) as f64 / 1000.0;
            if let Some(clash) = heard(later.clone(), unheard, late_s).filter(|_| holds) {
                let unheard = unheard + hold(&mut later, clash);
                heard(later, unheard, late_s);
            }
        }
    }
    let (_, unheard, q) = best.expect("as it is was heard");
    // After choosing the faders, try to keep the whole opening line.
    if let Some(reply) = bridge::after_fade(&q, a, b, beats) {
        let before = ear.hear(&q);
        let after = ear.hear(&reply);
        if after.voices_s <= before.voices_s && after.cut_s <= before.cut_s && after.lull_s <= before.lull_s
            && after.no_bass_s <= before.no_bass_s.max(2.0) && after.dip_db >= before.dip_db.min(-4.0)
        {
            *p = reply;
            return 0.0;
        }
    }
    *p = q;
    unheard
}

/// The last touches of a DJ's mix: the old song eased out, two voices kept apart, the next song held to its tempo and brought
/// up from under the old one.
pub(super) fn surface(p: &mut TransitionPlan, a: &TrackAnalysis, b: &TrackAnalysis) {
    if p.kind.beat_matched() {
        ease_out(p, a);
        bridge::keep_voices_apart(p, a, b);
        hold_tempo(p);
    }
    bridge::present(p, a, b);
    bridge::come_under(p, a, b);
}

/// Two voices for less than this are one taking over from the other, seconds.
pub(super) const CLASH_LEAST_S: f64 = 0.6;
/// Bars before the takeover at which the next song can enter instead.
pub(super) const ENTER_LATER_BARS: [f64; 4] = [8.0, 4.0, 2.0, 1.0];
/// Prefer to keep a phrase when the alternatives sound about as good.
/// Per second the new song enters late or the old singer leaves early.
pub(super) const SHORTEN_COST: f64 = 0.2;

/// What `s` seconds of the next song's singing not heard cost.
pub(super) fn unheard_cost(s: f64) -> f64 {
    UNHEARD_COST * s + (MISSED_COST - UNHEARD_COST) * (s - MISSED_S).max(0.0)
}

/// A next song that follows the old one's beats goes back to its own tempo only once the old one is on its way out.
pub(super) fn hold_tempo(p: &mut TransitionPlan) {
    let until = p.out_fade_end_ms as f64 - 0.25 * (p.out_fade_end_ms - p.out_fade_start_ms).max(0) as f64;
    let n = p.in_rates.len();
    // Anchor both edges of a vocal hold to the same words in the recording.
    let hold = p.held_back.map(|h| (p.in_song_ms(h.from_ms as f64), p.in_song_ms(h.at_ms as f64)));
    let [.., from, back] = p.in_rates.as_mut_slice() else { return };
    if back.speed != 1.0 || from.speed == 1.0 || from.at_ms >= until {
        return;
    }
    let held = crate::types::Rate { at_ms: until, speed: from.speed };
    back.at_ms += until - from.at_ms;
    p.in_rates.insert(n - 1, held);
    if let Some((mut h, (start, end))) = p.held_back.zip(hold) {
        h.at_ms = (p.wall_of_in_song(end).round() as i64).min(p.duration_ms);
        if h.part == crate::types::Part::Voice && h.from_ms > p.in_delay_ms && p.in_loop.is_none() {
            h.from_ms = (p.wall_of_in_song(start).round() as i64).min(h.at_ms);
        }
        p.held_back = Some(h);
    }
}

/// Sinking under both songs, per dB and second ([`bridge::sag`]); less than [`SAG_FREE`] is not worth another try.
pub(super) const SAG_COST: f64 = 0.12;
pub(super) const SAG_FREE: f64 = 2.0;
/// Sinking further, a mix on the beat is weighed against the other moves: two songs dying away on one beat.
pub(super) const SAG_MOST: f64 = 25.0;
pub(super) const SOONER_BARS: usize = 6;
/// A beat-matched mix's worth against the moves: over all of them, unless it lets more of the outgoing song's singing
/// go than they do.
pub(super) const LOCKED_WORTH: f64 = 3.2;
/// A DJ's mix on the beat shorter than this many bars into nothing in particular, and what it is worth beside the moves
/// that need no shared beat.
pub(super) const SHORT_BARS: f64 = 3.9;
pub(super) const SHORT_MS: f64 = 5_000.0;
pub(super) const SHORT_WORTH: f64 = 2.2;
/// Two grooves heard together unlocked ([`moves::grooves_together`]): free for the time a hand-off takes, then per
/// second, so a long blend of two songs that both drive is worth less than a quick one. A ride of eight bars landing
/// a drop loses to a tight one from about 5 s of it.
pub(super) const GROOVES_FREE_S: f64 = 3.5;
pub(super) const GROOVES_COST: f64 = 0.6;
