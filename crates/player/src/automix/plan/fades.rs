//! Mixes without a shared beat: what the two songs allow, and the crossfades between them.
use super::*;

/// `b` turned up or down to `lufs`, its opening's levels with it.
pub(super) fn level_to(b: &mut TrackAnalysis, lufs: f32) {
    if lufs <= -60.0 || b.lufs <= -60.0 {
        return;
    }
    let by = lufs - b.lufs;
    if let Some(head) = &mut b.head {
        // Half decibels below full scale.
        head.levels.iter_mut().chain(&mut head.mids).chain(&mut head.highs).chain(&mut head.parts).for_each(|l| *l = (f32::from(*l) - 2.0 * by).round().clamp(0.0, 255.0) as u8);
    }
    b.lufs = lufs;
}

pub(super) fn loudness_trim(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings) -> f32 {
    match (a, b) {
        (Some(a), Some(b)) if s.match_loudness => loudness_gap(a, b),
        _ => 0.0,
    }
}

pub(super) fn loudness_gap(a: &TrackAnalysis, b: &TrackAnalysis) -> f32 {
    if a.lufs > -60.0 && b.lufs > -60.0 { (a.lufs - b.lufs).clamp(-9.0, 9.0) } else { 0.0 }
}

/// How the two tracks sound together, from the stored overlap windows.
#[derive(Clone, Copy)]
pub(super) struct Verdict {
    /// Two vocals, or confident keys far apart: do not blend.
    pub(super) clash: bool,
    pub(super) cause: &'static str,
    /// A large loudness or brightness gap: keep the overlap short.
    pub(super) shorten: bool,
    pub(super) short_cause: &'static str,
}

/// Key confidence a key is trusted at.
pub const KEY_MIN_CONFIDENCE: f32 = 0.4;
/// Confident keys this far apart on the Camelot wheel do not blend.
pub(super) const KEY_FAR: i32 = 4;
pub(super) const KEYS_FAR: &str = "keys far apart";
/// Bars at a song's end and start whose singing makes them sung, for the pair gate.
pub(super) const SUNG_BARS: f64 = 8.0;
/// Loudness gap that shortens an overlap, dB.
pub(super) const LOUD_GAP_DB: f32 = 6.0;
/// Brightness ratio (octaves of centroid) that counts as a timbre mismatch.
pub(super) const TIMBRE_OCTAVES: f64 = 1.0;

pub(super) const VOCALS_OVERLAP: &str = "vocals overlap";
pub(super) const OVERLAP_NOTE: &str = ", vocals overlap";
pub(super) const TIMBRE_MISMATCH: &str = "timbre mismatch";
/// Incoming voice-band cut while the outgoing song sings: 18 dB at 1 kHz, about 6 dB at 500 Hz and 2 kHz.
pub(super) const VOCAL_DUCK_DB: f32 = -18.0;
/// The incoming mids let down under the outgoing song where nobody sings in them, as a DJ turns the knob: a guitar cut as
/// deep as a second voice sounds hollow.
pub(super) const MIDS_DOWN_DB: f32 = -6.0;
/// A line this short before the landing is a pickup to it, ms.
pub(super) const PICKUP_MS: f64 = 2_500.0;
pub(in crate::automix) const VOCAL_DUCK_HZ: f32 = 1_000.0;
/// How long the band takes to come back.
pub(in crate::automix) const VOCAL_RELEASE_MS: i64 = 1_200;
/// The high-pass that thins the outgoing voice after the swap, over the rest of the mix.
pub(in crate::automix) const VOCAL_HP_FROM_HZ: f32 = 200.0;
pub(in crate::automix) const VOCAL_HP_TO_HZ: f32 = 2_000.0;

/// Two voices over a plain fade: duck the incoming voice band through the first half.
pub(super) fn separate_in_fade(p: &mut TransitionPlan, s: &AutoMixSettings, sung_both: bool) {
    if !sung_both || !s.filter_effects || p.duration_ms < 2 * MIN_FADE_MS {
        return;
    }
    p.vocal_duck = Some(VocalDuck { until_ms: p.duration_ms / 2, release_ms: (p.duration_ms / 4).min(VOCAL_RELEASE_MS), db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
    p.reason += OVERLAP_NOTE;
}

// A spoken or harmonized answer can fall below the voice detector while the
// band fades. Use the last change in the music only while the bar is still
// audible. A full-volume instrumental outro doesn't need this extra room.
pub(super) fn quiet_answer(a: &TrackAnalysis) -> bool {
    a.stop_ms == 0 && a.gap_ms == 0 && a.mixramp_end_ms > a.exit_ms
        && (1..=12_000).contains(&(a.exit_ms - a.vocal_end_ms))
        && moves::bar_at(&a.outro_bars, a.exit_ms as f64)
            .is_some_and(|b| (FADE_HEARD_DB..=-FADE_MIN_DB).contains(&b.level_db))
}

/// Audio alone can miss a quiet reply. Leave a bar before the next singer,
/// or two bars after a nearby drum exit where the voice can carry on alone.
/// Timed words already tell us where the line ends.
pub(super) fn vocal_release(a: &TrackAnalysis) -> i64 {
    let last = a.vocal_end_ms;
    if last == 0 || !a.vocals.is_empty() {
        return last;
    }
    let bar = bar_ms(a).round() as i64;
    let release = if a.exit_ms > 0 && (last - MIN_FADE_MS..=last + 2 * bar).contains(&a.exit_ms) {
        a.exit_ms + 2 * bar
    } else if quiet_answer(a) {
        a.exit_ms + bar
    } else if a.silence_end_ms - last <= 4 * bar {
        last + bar
    } else {
        return last;
    };
    let mut end = a.silence_end_ms;
    for limit in [a.stop_ms, a.mixramp_end_ms, a.gap_ms] {
        if limit > 0 {
            end = end.min(limit);
        }
    }
    release.min(end).max(last)
}

/// A drop in level can be the band leaving a singer exposed. Require
/// a beat of voice over the last two bars to distinguish it from a ring-out.
pub(super) fn fading_vocal(a: &TrackAnalysis) -> bool {
    if !a.vocals.is_empty() || a.vocal_end_ms <= 0 || a.mixramp_end_ms <= 0 || a.gap_ms > 0 || a.stop_ms > 0 {
        return false;
    }
    let bar = bar_ms(a);
    if a.vocal_end_ms + (bar as i64) < a.mixramp_end_ms {
        return false;
    }
    let beats = bar_beats(a) as f64;
    let at = a.vocal_end_ms as f64 - bar / beats;
    let voice = |t| moves::bar_at(&a.outro_bars, t).filter(|b| b.level_db >= -25.0).map_or(0.0, |b| b.voice);
    (voice(at) + voice(at - bar)) * beats as f32 >= 1.0
}

// A quiet answer after the drums leave can escape the voice detector.
// Keep the dry deck open through the same margin we use for the faders.
pub(super) fn through_line(a: &TrackAnalysis) -> i64 {
    if !a.vocals.is_empty() {
        return a.vocal_end_ms;
    }
    if a.vocal_end_ms > 0 && a.exit_ms >= a.vocal_end_ms && a.stop_ms == 0
        && a.mixramp_end_ms - a.exit_ms > 2 * bar_ms(a) as i64 && !a.outro_bars.is_empty()
    {
        return vocal_release(a);
    }
    if fading_vocal(a) { a.vocal_end_ms } else { 0 }
}

/// A plain fade out of a song still singing once it would fall: the song holds until its last line ends, then falls
/// over what is left, a bar at least (where the fade runs to the song's own end, only what the song has left after
/// its last word: the song ends itself), as the incoming song, risen under it, takes over; that one's voice band is cut
/// until then so the line stays clear, and the outgoing song is darkened only once it has sung. A line sung past the
/// fade's end lengthens it, within `max_len`.
pub(super) fn hold_through_line(
    p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>,
    s: &AutoMixSettings, max_len: i64, release: i64,
) {
    let Some(a) = a.filter(|a| a.vocal_end_ms > 0) else {
        return;
    };
    let to_its_end = p.out_start_ms + p.duration_ms >= a.silence_end_ms - MIN_FADE_MS;
    let bar = bar_ms(a).round() as i64;
    let room = (a.silence_end_ms - p.out_start_ms).min(max_len);
    let sung = release - p.out_start_ms;
    // A voice estimate can run into the reverb after the band turns
    // quiet. Keep the audible part of that line even if there is no
    // room for a full bar after it. Don't lengthen into the quiet tail.
    let fading = fading_vocal(a);
    let audible = !fading && a.vocals.is_empty() && !a.outro_bars.is_empty()
        && a.mixramp_end_ms > p.out_start_ms + p.duration_ms && release >= a.mixramp_end_ms;
    let room = if audible { room.min(a.mixramp_end_ms - p.out_start_ms + MIN_FADE_MS) } else { room };
    let flexible = fading || !a.vocals.is_empty() || release > a.vocal_end_ms || audible;
    let fall = if to_its_end { MIN_FADE_MS } else if flexible { bar.min(room - sung).max(MIN_FADE_MS) } else { bar };
    if fading || !a.vocals.is_empty() || (!to_its_end && (sung + fall <= room || flexible)) {
        p.lengthen((sung + fall).min(room));
    }
    let hold = sung.min(p.duration_ms - fall);
    let end = p.out_fade_end_ms.max(hold + fall);
    // When the line runs right up to the end of the fade, a full bar
    // can put the next singer over it. Keep the same end and start later.
    let hold = b.and_then(|b| voice_crossfade_ms(a, b, p.in_start_ms))
        .map_or(hold, |cross| hold.max(sung.min(end - cross)));
    if hold <= p.out_fade_start_ms {
        return;
    }
    (p.out_fade_start_ms, p.out_fade_end_ms) = (hold, end);
    if let Some(l) = p.low_pass.as_mut() {
        (l.start_ms, l.end_ms) = (l.start_ms.max(hold), l.end_ms.max(p.out_fade_end_ms));
    }
    if s.filter_effects && p.vocal_duck.is_none_or(|d| d.until_ms < hold) {
        p.vocal_duck = Some(VocalDuck { until_ms: hold, release_ms: (p.duration_ms - hold).min(hold).min(VOCAL_RELEASE_MS), db: VOCAL_DUCK_DB, hz: VOCAL_DUCK_HZ });
    }
    p.reason += ", held through its last line";
}

/// If the next song opens with a sustained voice, allow one beat together
/// after its pickup. A soft entrance still needs time to fade in. Skip this
/// estimate when either track has timed words.
pub(super) fn voice_crossfade_ms(a: &TrackAnalysis, b: &TrackAnalysis, cue: i64) -> Option<i64> {
    if !a.vocals.is_empty() || !b.vocals.is_empty() || b.vocal_end_ms <= cue {
        return None;
    }
    let pickup = (b.vocal_start_ms - cue).max(0);
    let voice = b.intro_bars.first()?.voice * bar_beats(b) as f32;
    if pickup > bar_ms(b) as i64 || voice < 1.0 || !sung_ending(a) {
        return None;
    }
    let beat = (bar_ms(a) / bar_beats(a) as f64).round() as i64;
    Some((pickup + beat.clamp(400, 600)).max(900))
}

/// A plain fade's voices and bass.
pub(super) fn shape_fade(mut p: TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings, sung_both: bool, max_len: i64) -> TransitionPlan {
    separate_in_fade(&mut p, s, sung_both);
    let pickup = b.filter(|b| b.vocal_end_ms > 0).map(|b| (b.vocal_start_ms - p.in_start_ms).max(0));
    let release = a.map_or(0, |a| {
        let near_exit = a.exit_ms > 0 && (a.exit_ms - a.vocal_end_ms).abs() <= 2 * bar_ms(a) as i64;
        if pickup.is_some_and(|t| t < p.duration_ms) {
            vocal_release(a).max(bridge::held_note(a).unwrap_or_default())
        } else if near_exit || quiet_answer(a) {
            vocal_release(a)
        } else {
            a.vocal_end_ms
        }
    });
    hold_through_line(&mut p, a, b, s, max_len, release);
    // Keep the instrumental part of the opening under the last line. Delay the deck itself
    // so the first word still plays, even with the filters switched off.
    if let Some(pickup) = pickup.filter(|_| release > 0) {
        let until = release - p.out_start_ms;
        // An audio-only pickup can begin just before the detected onset.
        let margin = if b.is_some_and(|b| b.vocals.is_empty() && !b.intro_bars.is_empty()) { MIN_FADE_MS / 2 } else { 0 };
        let delay = (until + margin - pickup).min(p.out_fade_start_ms);
        if delay > 0 {
            p.in_delay_ms = delay;
            p.in_fade_start_ms = delay;
            // The first syllable needs at least the midpoint of the fade. Release
            // the voice filter over the instrumental pickup, before the word.
            let rise = p.in_fade_end_ms.min((2 * pickup).max(MIN_FADE_MS));
            p.in_fade_end_ms = (rise + delay).min(p.out_fade_end_ms);
            if let Some(duck) = p.vocal_duck.as_mut().filter(|_| delay + pickup >= until) {
                duck.until_ms = duck.until_ms.min(delay + pickup);
                duck.release_ms = duck.release_ms.min(duck.until_ms);
            }
        }
    }
    hand_over_bass_in_fade(&mut p, s);
    p
}

/// A plain fade in the DJ style: the bass changes hands once where the fades cross, over an eighth of the fade, so
/// two kicks that are not beat-matched thud together only while one gives way.
pub(super) fn hand_over_bass_in_fade(p: &mut TransitionPlan, s: &AutoMixSettings) {
    if !s.bass_swap || !profile(s.style).fade_swap || p.duration_ms < FADE_SWAP_MIN_MS {
        return;
    }
    let (from, to) = (p.in_fade_start_ms.max(p.out_fade_start_ms), p.in_fade_end_ms.min(p.out_fade_end_ms));
    let len = (p.duration_ms / 8).clamp(FADE_SWAP_MS.0, FADE_SWAP_MS.1);
    let at = ((from + to.max(from)) / 2 - len / 2).clamp(0, p.duration_ms - len);
    p.bass_swap = Some(BassSwap { at_ms: at, len_ms: len, cut_hz: BASS_CUT_HZ });
    p.reason += ", the bass handed over";
}

/// A plain fade this long or longer hands the bass over, in this many ms at least and at most.
pub(super) const FADE_SWAP_MIN_MS: i64 = 2_000;
pub(super) const FADE_SWAP_MS: (i64, i64) = (500, 2_000);

/// A bar of `a`, ms; two seconds without a tempo.
pub(in crate::automix) fn bar_ms(a: &TrackAnalysis) -> f64 {
    if a.bpm > 0.0 && a.bpm.is_finite() { 60_000.0 / a.bpm * bar_beats(a) as f64 } else { 2_000.0 }
}

/// Three confirmed beats establish two intervals even when the
/// tempo estimate for the rest of the ending was unreliable.
pub(super) fn has_pulse(a: &TrackAnalysis, from: i64, to: i64) -> bool {
    a.outro_stability >= MIN_STABILITY || a.outro_beats.iter()
        .filter(|x| x.sure && (from..=to).contains(&x.at_ms)).nth(2).is_some()
}

/// The outgoing song still sings after its time `t`, ms.
pub(super) fn sings_after(a: &TrackAnalysis, t: f64) -> bool {
    a.vocal_end_ms > 0 && a.vocal_end_ms as f64 > t
}

/// The incoming song sings before its time `t`, ms.
pub(super) fn sings_before(b: &TrackAnalysis, t: f64) -> bool {
    b.vocal_end_ms > 0 && (b.vocal_start_ms as f64) < t
}

/// Both ends sung: the outgoing song's last bars before it leaves, and the incoming song's first.
pub(super) fn sung_both_ends(a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) -> bool {
    sings_after(a, Ending::of(a, out_dur).leave(0.0) - SUNG_BARS * bar_ms(a)) && sings_before(b, b.silence_start_ms as f64 + SUNG_BARS * bar_ms(b))
}

pub(super) fn pair_gate(a: &TrackAnalysis, b: &TrackAnalysis, out_dur: i64) -> Verdict {
    let mut v = Verdict { clash: false, cause: "", shorten: false, short_cause: "" };
    if camelot_dist(a, b).is_some_and(|d| d >= KEY_FAR) {
        v.clash = true;
        v.cause = KEYS_FAR;
    } else if sung_both_ends(a, b, out_dur) {
        v.clash = true;
        v.cause = VOCALS_OVERLAP;
    }
    if a.lufs > -60.0 && b.lufs > -60.0 && (a.lufs - b.lufs).abs() > LOUD_GAP_DB {
        v.shorten = true;
        v.short_cause = "loudness gap";
    } else if a.outro_centroid > 0.0
        && b.intro_centroid > 0.0
        && (a.outro_centroid as f64 / b.intro_centroid as f64).log2().abs() > TIMBRE_OCTAVES
    {
        v.shorten = true;
        v.short_cause = TIMBRE_MISMATCH;
    }
    v
}

/// A fade's filter: a soft low-pass on the outgoing song over the second half only where confident keys clash, so its
/// chords give way. No sweep down to a muffle: that "underwater" fade is what Apple dropped in iOS 27.
pub(super) fn apply_fade_filter(p: &mut TransitionPlan, a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, s: &AutoMixSettings, dur: i64) {
    if !s.filter_effects || dur < 2000 {
        return;
    }
    if a.zip(b).is_some_and(|(a, b)| camelot_dist(a, b).is_some_and(|d| d >= KEY_CLASH)) {
        p.low_pass = Some(low_pass(dur / 2, dur, SWEEP_TO_HZ_SOFT));
    }
}

/// Confident keys this far apart on the Camelot wheel clash under a fade.
pub(super) const KEY_CLASH: i32 = 3;

/// A fade aligned to the one usable grid when the two could not be locked: an exit on outgoing downbeats, or an
/// entrance on an incoming downbeat. No tempo change.
pub(super) fn one_grid(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, short: bool, why_not: &str) -> Option<TransitionPlan> {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let tail = if why_not.is_empty() { String::new() } else { format!(" ({why_not})") };
    let ending = a.map(|x| Ending::of(x, out_dur));
    let end_a = ending.map_or(out_dur, |e| e.leave(0.0).round() as i64);
    // Gone by where the outgoing song turns quiet (its MixRamp end, `slack` after it), as an effect leaves: a fade
    // over a dying tail brings the next song up from near silence.
    let leave_by = |slack: f64| a.filter(|x| x.mixramp_end_ms > x.silence_start_ms).map_or(end_a, |x| {
        let end = ((x.mixramp_end_ms as f64 + slack).round() as i64).min(end_a);
        end.max(fading_release(x, out_dur))
    });
    let skipped = |heard_end: i64| ending.map_or((out_dur - heard_end) as f64, |e| e.skipped(heard_end as f64));
    // The profile's fade lengths, the one fewer voices sing over the other in first.
    let out_bars = profile(s.style).fade_bars[short as usize];
    let fade = |start: i64, in_start: i64, dur: i64, reason: String| {
        let mut p = blank(TransitionKind::MixRampFade, start, in_start, dur, String::new());
        apply_fade_filter(&mut p, a, b, s, dur);
        p.in_gain_db = loudness_trim(a, b, s);
        p.reason = reason;
        p
    };
    // Holding the fader cannot rescue a word beyond the transition limit.
    // Leave the grid if no downbeat allows the line to finish.
    let through_line = a.map_or(0, |a| match through_line(a) {
        0 => 0,
        t => (t + MIN_FADE_MS).min(music_end(a, out_dur)),
    });
    let quietest = |fades: Vec<TransitionPlan>| fades.into_iter().filter(|p| p.out_start_ms + max_len >= through_line).min_by_key(|p| over_voices(a, b, p));
    if let Some(g) = a.filter(|x| grid_ok(x)) {
        let beat = 60_000.0 / g.bpm;
        let bpb = bar_beats(g);
        let in_start = moves::music_start(b, in_dur);
        let bars_out = Bars::leaving(g, beat);
        let downbeat = |t: f64| bars_out.before(t).round() as i64;
        // At the end, or on the bar the outgoing singing ends on, over the instrumental bars after it (a closing
        // breakdown's too).
        let after_line = (g.vocal_end_ms > 0).then(|| downbeat(g.vocal_end_ms as f64 + 0.5 * beat));
        let end = leave_by(beat);
        let through = ending.map_or(out_dur, |e| if e.breakdown { e.music_end } else { e.exit }.round() as i64).min(end);
        let mut fades = Vec::new();
        for bars in out_bars {
            let dur = (*bars as f64 * bpb as f64 * beat).round() as i64;
            if dur > max_len || dur < MIN_FADE_MS {
                continue;
            }
            for (start, until, at) in [(downbeat(end as f64 - dur as f64), end, ""), (after_line.unwrap_or(-1), through, ", after its last line")] {
                if start < g.silence_start_ms || start + dur > until || skipped(start + dur) > MAX_SKIP_MS as f64 {
                    continue;
                }
                fades.push(fade(start, in_start, dur, format!("downbeat-aligned fade, {bars} bars out{at}{tail}")));
            }
        }
        if let Some(p) = quietest(fades) {
            return Some(p);
        }
    }
    // Else enter on the incoming song's first downbeat.
    if let Some(g) = b.filter(|x| grid_ok(x)) {
        let beat = 60_000.0 / g.bpm;
        let bpb = bar_beats(g);
        let in_start = Bars::entering(g, beat).from(g.silence_start_ms as f64).round().max(0.0) as i64;
        if in_start - g.silence_start_ms > MAX_SKIP_MS || sings_before(g, in_start as f64) {
            return None;
        }
        let mut fades = Vec::new();
        for bars in out_bars {
            let dur = (*bars as f64 * bpb as f64 * beat).round() as i64;
            if dur > max_len || dur < MIN_FADE_MS || dur > in_dur - in_start {
                continue;
            }
            let start = leave_by(0.0) - dur;
            if start < 0 || skipped(start + dur) > MAX_SKIP_MS as f64 {
                continue;
            }
            fades.push(fade(start, in_start, dur, format!("downbeat-aligned fade, {bars} bars in{tail}")));
        }
        return quietest(fades);
    }
    None
}

/// How many of a fade's songs sing over the other (the outgoing one into the fade's second half, the incoming one
/// before it ends), and for how long: a voice that cannot be kept apart is kept short.
pub(super) fn over_voices(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, p: &TransitionPlan) -> (u8, i64) {
    let out = a.is_some_and(|a| sings_after(a, (p.out_start_ms + p.duration_ms / 2) as f64));
    let inc = b.is_some_and(|b| sings_before(b, (p.in_start_ms + p.duration_ms) as f64));
    let n = out as u8 + inc as u8;
    (n, if n > 0 { p.duration_ms } else { 0 })
}

pub(super) fn fading_release(a: &TrackAnalysis, duration: i64) -> i64 {
    if fading_vocal(a) { (a.vocal_end_ms + MIN_FADE_MS).min(music_end(a, duration)) } else { 0 }
}

pub(super) fn mixramp(a: Option<&TrackAnalysis>, b: Option<&TrackAnalysis>, room: Room, s: &AutoMixSettings, why_not: &str) -> TransitionPlan {
    let Room { out_dur, in_dur, max_len, .. } = room;
    let end_a = a.map_or(out_dur, |a| {
        let end = Ending::of(a, out_dur).leave(0.0).round() as i64;
        end.max(fading_release(a, out_dur))
    });
    let in_start = moves::music_start(b, in_dur);
    // The outgoing quiet tail and the incoming quiet head (an exit before the end has no quiet tail).
    let tail = a.map(|a| if a.mixramp_end_ms > 0 && a.mixramp_end_ms <= end_a { end_a - a.mixramp_end_ms } else { 0 });
    let head = b.map(|b| if b.mixramp_start_ms > 0 { (b.mixramp_start_ms - in_start).max(0) } else { 0 });
    let mut dur = tail.unwrap_or(0) + head.unwrap_or(0);
    if tail.is_none() || head.is_none() {
        dur = dur.max(max_len.min(4000));
    }
    let dur = dur.max(MIN_MIXRAMP_MS).clamp(MIN_FADE_MS.min(max_len), max_len);
    let mut p = blank(TransitionKind::MixRampFade, end_a - dur, in_start, dur, String::new());
    // A quiet start rides its own ramp; a loud one comes in at once only over the outgoing song's quiet tail,
    // and over a loud ending fades in as that one fades out.
    p.in_fade_end_ms = match (head, tail) {
        (Some(h), _) if h > 0 => h.clamp(MIN_FADE_MS.min(dur), dur),
        (Some(_), Some(t)) if t > 0 => MIN_FADE_MS.min(dur),
        _ => dur,
    };
    apply_fade_filter(&mut p, a, b, s, dur);
    p.in_gain_db = loudness_trim(a, b, s);
    p.reason = format!("mixramp fade {:.1} s{}", dur as f64 / 1000.0, if why_not.is_empty() { String::new() } else { format!(" ({why_not})") });
    p
}
